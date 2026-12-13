use std::f64::consts::TAU;

/// Tonal family selected by the installed vehicle's engine data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineSound {
    /// A combustion voice with source-inspired firing pulses.
    Combustion {
        /// Pulses per two revolutions in the acoustic profile. Without an
        /// authored pattern the voice uses one pulse per revolution.
        firing_pulses: Option<u8>,
        /// Diesel compression adds stronger lower harmonics and a rougher exhaust.
        diesel: bool,
    },
    /// Electric powertrain without an exhaust pulse train.
    Electric,
}

/// A continuous monophonic vehicle voice fed by speed and load from the powertrain.
pub struct EngineVoice {
    sound: EngineSound,
    sample_rate: f64,
    rpm_rate: f64,
    load_rate: f64,
    gain_rate: f64,
    target_rpm: f64,
    target_load: f64,
    running: bool,
    rpm: f64,
    load: f64,
    amplitude: f64,
    phase: f64,
    noise: f64,
    random: u32,
}

impl EngineVoice {
    /// Create a silent engine at the selected internal PCM sampling rate.
    pub fn new(sound: EngineSound, sample_rate: u32) -> Option<Self> {
        if !(16_000..=192_000).contains(&sample_rate)
            || matches!(sound, EngineSound::Combustion { firing_pulses: Some(pulses), .. } if !(2..=16).contains(&pulses))
        {
            return None;
        }
        let sample_rate = f64::from(sample_rate);
        let coefficient = |seconds: f64| 1.0 - (-1.0 / (seconds * sample_rate)).exp();
        Some(Self {
            sound,
            sample_rate,
            rpm_rate: coefficient(0.040),
            load_rate: coefficient(0.035),
            gain_rate: coefficient(0.045),
            target_rpm: 0.0,
            target_load: 0.0,
            running: false,
            rpm: 0.0,
            load: 0.0,
            amplitude: 0.0,
            phase: 0.0,
            noise: 0.0,
            random: 0x6c07_8965,
        })
    }

    /// Apply a measured operating point. Invalid values leave playback unchanged.
    pub fn update(&mut self, rpm: f32, load: f32, running: bool) -> bool {
        if !(0.0..=16_000.0).contains(&rpm) || !(0.0..=1.0).contains(&load) {
            return false;
        }
        self.target_rpm = if running { f64::from(rpm) } else { 0.0 };
        self.target_load = if running { f64::from(load) } else { 0.0 };
        self.running = running;
        true
    }

    /// Fill a PCM slice without allocating. Keep phase continuous across updates.
    pub fn render(&mut self, output: &mut [f32]) {
        let pitch_per_rpm = match self.sound {
            EngineSound::Combustion { firing_pulses, .. } => {
                f64::from(firing_pulses.unwrap_or(2)) / 120.0
            }
            EngineSound::Electric => 1.0 / 60.0,
        };
        for sample in output {
            self.rpm += (self.target_rpm - self.rpm) * self.rpm_rate;
            self.load += (self.target_load - self.load) * self.load_rate;
            let gain = if self.running {
                match self.sound {
                    EngineSound::Combustion { .. } => 0.16 + 0.33 * self.load,
                    EngineSound::Electric => {
                        let shaft_gain = ((self.rpm - 800.0) / 1300.0).clamp(0.0, 1.0);
                        0.14 * shaft_gain + 0.12 * self.load
                    }
                }
            } else {
                0.0
            };
            self.amplitude += (gain - self.amplitude) * self.gain_rate;
            if !self.running && self.amplitude < 0.00001 {
                self.amplitude = 0.0;
                *sample = 0.0;
                continue;
            }

            let base_frequency = self.rpm * pitch_per_rpm;
            self.phase = (self.phase + TAU * base_frequency / self.sample_rate) % TAU;
            let partial = |harmonic: f64, offset: f64| {
                let frequency = base_frequency * harmonic / self.sample_rate;
                let bandwidth = ((0.48 - frequency) / 0.08).clamp(0.0, 1.0);
                (self.phase * harmonic + offset).sin() * bandwidth
            };
            let tone = match self.sound {
                EngineSound::Combustion { diesel, .. } => {
                    let second = if diesel { 0.30 } else { 0.20 };
                    let roughness = if diesel { 0.22 } else { 0.12 };
                    partial(1.0, 0.0) * 0.48
                        + partial(2.0, 0.18) * second
                        + partial(3.0, 0.46) * (0.05 + 0.11 * self.load)
                        + partial(4.0, 0.0) * 0.035 * self.load
                        + self.exhaust_noise() * roughness * (0.25 + self.load * 0.75)
                }
                EngineSound::Electric => {
                    partial(3.0, 0.0) * 0.58
                        + partial(6.0, 0.0) * 0.22 * self.load
                        + partial(1.0, 0.0) * 0.11
                }
            };
            *sample = (self.amplitude * tone) as f32;
        }
    }

    pub(crate) fn finished(&self) -> bool {
        !self.running && self.amplitude == 0.0
    }

    fn exhaust_noise(&mut self) -> f64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        let sample = 2.0 * f64::from(self.random) / f64::from(u32::MAX) - 1.0;
        self.noise += (sample - self.noise) * 0.18;
        self.noise
    }
}
