//! Continuous stereo weather and surroundings. Filters follow the device rate.
use std::f32::consts::TAU;

mod surroundings;

/// Relative outdoor levels derived from the weather and the listener's surroundings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AmbienceFrame {
    /// Smoothed low wind.
    pub wind: f32,
    /// Direct high-frequency rain on the street.
    pub rain: f32,
    /// Attenuation of higher frequencies by nearby walls and roofs.
    pub shelter: f32,
    /// Outdoor daylight, from full night (0) to full day (1).
    pub daylight: f32,
    /// Diffuse city activity at the listener before time-of-day adjustments.
    pub city: f32,
    /// Closest audible water, [distance gain, pan] with -1 at the left ear.
    pub water: [f32; 2],
    /// Park birds, [distance gain, pan] before weather and daylight adjustments.
    pub birds: [f32; 2],
}

impl AmbienceFrame {
    /// Wet precipitation is normalized. Wind is in m/s and enclosure is a ray hit fraction.
    pub fn from_weather(
        rain: f32,
        wind_mps: f32,
        enclosure: f32,
        wall_distance: f32,
        roof: bool,
    ) -> Option<Self> {
        if !(0.0..=1.0).contains(&rain)
            || !(0.0..=50.01).contains(&wind_mps)
            || !(0.0..=1.0).contains(&enclosure)
            || !wall_distance.is_finite()
            || wall_distance < 0.0
        {
            return None;
        }
        let nearby = 1.0 - (wall_distance / 40.).min(1.0);
        let shade = enclosure * (0.39 + 0.46 * nearby);
        let shelter = if roof { 0.78 + 0.22 * shade } else { shade };
        Some(Self {
            wind: (0.09 + 0.91 * (wind_mps / 15.0).min(1.)) * (1.0 - 0.64 * shelter),
            rain: rain.sqrt() * (1.0 - 0.70 * shelter),
            shelter,
            ..Self::default()
        })
    }

    /// Add local sound levels from the scene. The two positional sources use
    /// [gain, pan], with pan -1 on the left and +1 on the right. All other
    /// inputs are normalized. Invalid frames never reach the audio callback.
    pub fn with_surroundings(
        mut self,
        daylight: f32,
        city: f32,
        water: [f32; 2],
        birds: [f32; 2],
    ) -> Option<Self> {
        self.daylight = daylight;
        self.city = city;
        self.water = water;
        self.birds = birds;
        self.valid().then_some(self)
    }

    fn valid(self) -> bool {
        [self.wind, self.rain, self.shelter, self.daylight, self.city]
            .into_iter()
            .all(|v| (0.0..=1.0).contains(&v))
            && [self.water, self.birds]
                .into_iter()
                .all(|[gain, pan]| (0.0..=1.0).contains(&gain) && (-1.0..=1.0).contains(&pan))
    }
}

/// Pan and spectral balance are determined once per scene update.
#[derive(Clone, Copy, Default)]
struct Levels {
    wind: f32,
    rain: f32,
    shelter: f32,
    city: [f32; 2],
    water: [f32; 2],
    birds: [f32; 2],
}

impl From<AmbienceFrame> for Levels {
    fn from(air: AmbienceFrame) -> Self {
        let open = 1.0 - 0.72 * air.shelter;
        let gains = |[level, pan]: [f32; 2]| {
            let gain = level * open;
            [
                gain * (0.5 - 0.5 * pan).sqrt(),
                gain * (0.5 + 0.5 * pan).sqrt(),
            ]
        };
        // Recover precipitation before roof attenuation. A park remains
        // quiet in a downpour even if the listener walks indoors.
        let rain = (air.rain / (1.0 - 0.70 * air.shelter)).min(1.0);
        let birds = 0.049 * air.daylight * (1.0 - rain * rain);
        let city = open * air.city;
        Self {
            wind: air.wind,
            rain: air.rain,
            shelter: air.shelter,
            city: [
                city * (0.044 + 0.088 * air.daylight),
                city * (0.004 + 0.050 * air.daylight),
            ],
            water: gains(air.water),
            birds: gains(air.birds).map(|g| g * birds),
        }
    }
}

impl Levels {
    fn approach(&mut self, goal: &Self, alpha: f32) {
        self.rain += (goal.rain - self.rain) * alpha;
        self.wind += (goal.wind - self.wind) * alpha;
        self.shelter += (goal.shelter - self.shelter) * alpha;
        // Complete fades so an absent source costs no synthesis or denormals.
        let fade = |now: &mut [f32; 2], target: [f32; 2]| {
            if *now != target {
                for (value, wanted) in now.iter_mut().zip(target) {
                    let next = *value + (wanted - *value) * alpha;
                    *value = if next == *value || (next - wanted).abs() < 1e-7 {
                        wanted
                    } else {
                        next
                    };
                }
            }
        };
        fade(&mut self.city, goal.city);
        fade(&mut self.water, goal.water);
        fade(&mut self.birds, goal.birds);
    }
}

#[derive(Default, Clone, Copy)]
struct Ear {
    high: f32,
    low: f32,
    wind: f32,
    rumble: f32,
    drop: f32,
    muffled: f32,
}

#[derive(Default, Clone, Copy)]
struct Coeff {
    high: f32,
    low: f32,
    wind: f32,
    rumble: f32,
    drip: f32,
    wall: f32,
    slew: f32,
    bass: f32,
    tyre: f32,
    foam: f32,
    period: f32,
    rate: f32,
}

impl Coeff {
    fn new(rate: u32) -> Self {
        let rate = rate as f32;
        let pole = |hz: f32| 1. - (-TAU * hz / rate).exp();
        Self {
            high: pole(6800.),
            low: pole(680.),
            wind: pole(360.),
            rumble: pole(65.),
            drip: pole(19.),
            wall: pole(840.),
            slew: pole(0.95),
            bass: pole(205.),
            tyre: pole(1910.),
            foam: pole(3240.),
            period: 1.0 / rate,
            rate,
        }
    }
}

impl Ear {
    fn sample(
        &mut self,
        air: &Levels,
        c: &Coeff,
        noise: f32,
        gust: f32,
        drop: f32,
        scene: f32,
    ) -> f32 {
        self.high += c.high * (noise - self.high);
        self.low += c.low * (noise - self.low);
        self.wind += c.wind * (0.60 * gust + 0.40 * noise - self.wind);
        self.rumble += c.rumble * (self.wind - self.rumble);
        self.drop += drop - c.drip * self.drop;
        let out = scene
            + (self.wind - self.rumble) * air.wind * 0.15
            + (self.high - self.low) * (0.058 + 0.16 * self.drop.min(1.0)) * air.rain;
        self.muffled += c.wall * (out - self.muffled);
        out + (self.muffled - out) * air.shelter
    }
}

#[derive(Default)]
pub(super) struct Ambience {
    seed: u32,
    ears: [Ear; 2],
    params: Coeff,
    now: Levels,
    goal: Levels,
    scene: surroundings::Sources,
}

impl Ambience {
    pub(super) fn set(&mut self, frame: AmbienceFrame, rate: u32) -> bool {
        if !frame.valid() || !(8000..=384_000).contains(&rate) {
            return false;
        }
        if self.seed == 0 {
            self.seed = 0x9fe0c02b;
        }
        if self.params.rate != rate as f32 {
            self.params = Coeff::new(rate);
        }
        self.goal = frame.into();
        true
    }

    pub(super) fn render(&mut self, out: &mut [[f32; 2]], gain: f32) {
        if self.seed == 0 {
            return;
        }
        let c = self.params;
        for pair in out {
            self.now.approach(&self.goal, c.slew);
            let scene = self.scene.sample(&self.now, &c);
            let gust = noise(&mut self.seed);
            let probability = (18. + self.now.rain * 46.) * c.period;
            for (i, dest) in pair.iter_mut().enumerate() {
                let hiss = noise(&mut self.seed);
                let chance = noise(&mut self.seed);
                let drop = if chance + 1. < probability {
                    0.6 + 0.35 * gust
                } else {
                    0.
                };
                *dest += self.ears[i].sample(&self.now, &c, hiss, gust, drop, scene[i]) * gain;
            }
        }
    }
}

fn noise(seed: &mut u32) -> f32 {
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *seed = x;
    (x >> 8) as f32 * (1. / 8_388_608.) - 1.
}
