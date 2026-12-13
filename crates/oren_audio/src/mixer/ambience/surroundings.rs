//! Procedural distant traffic, small waves breaking on a bank, and park calls.
//! Sources have independent clocks and random streams. Toggling one leaves
//! the waveform and timing of the others alone.
use super::{Coeff, Levels, noise};

pub(super) struct Sources {
    city: [Lane; 2],
    passing: Swell,
    water: Bank,
    birds: Trill,
    traffic_seed: u32,
    water_seed: u32,
    birds_seed: u32,
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            city: Default::default(),
            passing: Swell::default(),
            water: Bank::default(),
            birds: Trill::default(),
            traffic_seed: 0x7d6a_0c35,
            water_seed: 0x43f5_9a1d,
            birds_seed: 0xb194_c317,
        }
    }
}

impl Sources {
    pub(super) fn sample(&mut self, air: &Levels, c: &Coeff) -> [f32; 2] {
        let mut out = [0.; 2];
        if air.city != [0.; 2] {
            let swell = self.passing.sample(c.period, 0.21, &mut self.traffic_seed);
            let [rumble, tyres] = air.city;
            // The higher band follows a car across the stereo field.
            let t = self.passing.position;
            for (i, side) in [1. - t, t].into_iter().enumerate() {
                let hiss = tyres * (0.23 + swell * side);
                out[i] = self.city[i].sample(c, noise(&mut self.traffic_seed), rumble, hiss);
            }
        }
        if air.water != [0.; 2] {
            let splash = self.water.sample(c, &mut self.water_seed);
            out[0] += splash * air.water[0];
            out[1] += splash * air.water[1];
        }
        if air.birds != [0.; 2] {
            let song = self.birds.sample(c.period, &mut self.birds_seed);
            out[0] += song * air.birds[0];
            out[1] += song * air.birds[1];
        }
        out
    }
}

#[derive(Default)]
struct Swell {
    position: f32,
    speed: f32,
    height: f32,
}

impl Swell {
    fn sample(&mut self, dt: f32, frequency: f32, seed: &mut u32) -> f32 {
        if self.position >= 1. || self.speed == 0. {
            self.position = 0.;
            self.speed = frequency * (1. + 0.43 * noise(seed));
            self.height = 0.80 + 0.20 * noise(seed);
        }
        let t = self.position;
        self.position += dt * self.speed;
        let envelope = 4. * t * (1. - t);
        self.height * envelope * envelope
    }
}

#[derive(Default)]
struct Lane {
    low: f32,
    mid: f32,
    high: f32,
}

impl Lane {
    fn sample(&mut self, c: &Coeff, white: f32, rumble: f32, hiss: f32) -> f32 {
        self.low += c.rumble * (white - self.low);
        self.mid += c.bass * (white - self.mid);
        self.high += c.tyre * (white - self.high);
        rumble * (self.mid - self.low) + hiss * (self.high - self.mid)
    }
}

#[derive(Default)]
struct Bank {
    wave: Swell,
    low: f32,
    body: f32,
    foam: f32,
    burst: f32,
}

impl Bank {
    fn sample(&mut self, c: &Coeff, seed: &mut u32) -> f32 {
        let wave = self.wave.sample(c.period, 0.87, seed);
        let white = noise(seed);
        self.low += c.bass * (white - self.low);
        self.body += c.low * (white - self.body);
        self.foam += c.foam * (white - self.foam);
        // A crest breaks into small, short-lived splashes.
        self.burst -= c.drip * self.burst;
        if noise(seed) + 1. < (3. + 68. * wave) * c.period {
            self.burst = 0.45 + 0.55 * wave;
        }
        (self.body - self.low) * (0.056 + 0.13 * wave)
            + (self.foam - self.body) * (0.024 * wave + 0.10 * self.burst)
    }
}

#[derive(Default)]
struct Trill {
    remaining: u32,
    pause: f32,
    pitch: f32,
    speed: f32,
    position: f32,
    phase: f32,
    glide: f32,
}

impl Trill {
    fn sample(&mut self, dt: f32, seed: &mut u32) -> f32 {
        if self.pause > 0. {
            self.pause -= dt;
            return 0.;
        }
        if self.speed == 0. {
            if self.remaining == 0 {
                self.remaining = 3 + (*seed % 5);
                self.pitch = 1920. + 360. * noise(seed);
            }
            self.remaining -= 1;
            self.glide = 620. * noise(seed);
            self.speed = 12. + 4. * noise(seed);
            self.position = 0.;
        }
        let t = self.position;
        let arch = 4. * t * (1. - t);
        self.position += dt * self.speed;
        self.phase += (self.pitch + 560. * arch + self.glide * (2. * t - 1.)) * dt;
        if self.phase >= 1. {
            self.phase -= 1.;
        }
        // Two parabolas approximate a sine, with a small curvature correction.
        // A zero-slope amplitude envelope keeps note boundaries click-free.
        let x = 4. * self.phase - 2.;
        let wave = x * (2. - x.abs());
        if self.position >= 1. {
            self.speed = 0.;
            self.pause = if self.remaining == 0 {
                2.85 + 1.45 * noise(seed)
            } else {
                0.057 + 0.027 * noise(seed)
            };
        }
        wave * (0.775 + 0.225 * wave.abs()) * arch * arch
    }
}
