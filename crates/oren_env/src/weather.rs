//! Deterministic fixed-step weather data and continuous transitions.

use super::sun::Date;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const HZ: u64 = oren_shared::SIMULATION_HZ as u64;
const TYPES: usize = 7;

/// An authored state in the automatic weather transition table.
#[repr(usize)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WeatherKind {
    /// Open sky.
    Clear,
    /// Clouds with openings.
    PartlyCloudy,
    /// A mostly covered sky.
    Overcast,
    /// Liquid precipitation.
    Rain,
    /// Heavy liquid precipitation and stronger wind.
    Storm,
    /// Low visibility near the ground.
    Fog,
    /// Solid precipitation in cold air.
    Snow,
}

const KINDS: [WeatherKind; TYPES] = [
    WeatherKind::Clear,
    WeatherKind::PartlyCloudy,
    WeatherKind::Overcast,
    WeatherKind::Rain,
    WeatherKind::Storm,
    WeatherKind::Fog,
    WeatherKind::Snow,
];

/// Per-kind targets before time of day and a player's explicit temperature command.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Normalized amount of cloud overhead.
    pub cloud: f32,
    /// Relative humidity as a fraction.
    pub humidity: f32,
    /// Fraction of maximum precipitation intensity.
    pub precipitation: f32,
    /// Target horizontal wind speed.
    pub wind_mps: f32,
    /// Effective near-ground visibility in metres.
    pub visibility_m: f32,
    /// Added to the seasonal temperature at this type of weather.
    pub temperature_offset_c: f32,
}

impl Profile {
    fn valid(self) -> bool {
        [self.cloud, self.humidity, self.precipitation]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
            && (0.0..=50.0).contains(&self.wind_mps)
            && (20.0..=32_000.0).contains(&self.visibility_m)
            && (-25.0..=25.0).contains(&self.temperature_offset_c)
    }
}

/// Packed source data with two seasonal transition weight tables.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherConfig {
    /// Weather data schema.
    pub version: u16,
    /// Conditions in enum order from clear to snow.
    pub profiles: [Profile; TYPES],
    /// Rows sum weights for a next kind in the warm season.
    pub warm: [[u16; TYPES]; TYPES],
    /// Rows sum weights for a next kind in the cold season.
    pub cold: [[u16; TYPES]; TYPES],
    /// Inclusive target hold durations in real seconds.
    pub hold_seconds: [u16; 2],
    /// Inclusive transition durations in real seconds.
    pub transition_seconds: [u16; 2],
    /// Temperature around the day's mean for each month.
    pub monthly_temperature_c: [f32; 12],
    /// Difference between the day's mean and its warmest or coldest hour.
    pub daily_amplitude_c: f32,
}

impl WeatherConfig {
    /// Parse exact RON data and reject invalid values.
    pub fn from_ron(text: &str) -> Result<Self, String> {
        let config: Self = ron::from_str(text).map_err(|error| error.to_string())?;
        config.validate()?;
        Ok(config)
    }

    /// Read the original authored weather table packaged with the game.
    pub fn bundled() -> Result<Self, String> {
        Self::from_ron(include_str!("../../../data/weather.ron"))
    }

    /// Validate ranges before installing the definition.
    pub fn validate(&self) -> Result<(), &'static str> {
        let valid_interval = |[low, high]: [u16; 2], range: std::ops::RangeInclusive<u16>| {
            low <= high && range.contains(&low) && range.contains(&high)
        };
        if self.version != 1
            || self.profiles.iter().any(|profile| !profile.valid())
            || !valid_interval(self.hold_seconds, 600..=1_800)
            || !valid_interval(self.transition_seconds, 60..=120)
            || !self
                .monthly_temperature_c
                .iter()
                .all(|value| (-50.0..=45.0).contains(value))
            || !(0.0..=20.0).contains(&self.daily_amplitude_c)
        {
            return Err("Некорректные параметры погоды");
        }
        for table in [&self.warm, &self.cold] {
            for (from, weights) in table.iter().enumerate() {
                if !weights.iter().enumerate().any(|(to, &weight)| {
                    to != from && to != WeatherKind::Snow as usize && weight > 0
                }) {
                    return Err("Для состояния нужен доступный следующий тип погоды");
                }
            }
        }
        Ok(())
    }
}

/// Conditions at a single simulation step. All consumers use this same sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherSample {
    /// Destination kind when a transition is in progress.
    pub kind: WeatherKind,
    /// Cloud cover, in [0, 1].
    pub cloud: f32,
    /// Relative humidity, in [0, 1].
    pub humidity: f32,
    /// Rain intensity, in [0, 1].
    pub rain: f32,
    /// Snow intensity, in [0, 1]. Zero in air at +1 °C and above.
    pub snow: f32,
    /// Wind in world X/Z metres per second.
    pub wind_xz_mps: [f32; 2],
    /// Effective ground visibility.
    pub visibility_m: f32,
    /// Temperature to apply to ground and precipitation.
    pub temperature_c: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Conditions {
    cloud: f32,
    humidity: f32,
    rain: f32,
    snow: f32,
    wind: [f32; 2],
    visibility: f32,
    temperature_offset: f32,
}

impl Conditions {
    fn from(profile: Profile, kind: WeatherKind, angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        let snow = if kind == WeatherKind::Snow {
            profile.precipitation
        } else {
            0.0
        };
        Self {
            cloud: profile.cloud,
            humidity: profile.humidity,
            rain: profile.precipitation - snow,
            snow,
            wind: [profile.wind_mps * cos, profile.wind_mps * sin],
            visibility: profile.visibility_m,
            temperature_offset: profile.temperature_offset_c,
        }
    }

    fn transition(self, target: Self, t: f32) -> Self {
        let blend = |a, b| (b - a) * t + a;
        Self {
            cloud: blend(self.cloud, target.cloud),
            humidity: blend(self.humidity, target.humidity),
            rain: blend(self.rain, target.rain),
            snow: blend(self.snow, target.snow),
            wind: [
                blend(self.wind[0], target.wind[0]),
                blend(self.wind[1], target.wind[1]),
            ],
            visibility: blend(self.visibility, target.visibility),
            temperature_offset: blend(self.temperature_offset, target.temperature_offset),
        }
    }
}

/// Serializable weather clock, current blend and random state.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherCheckpoint {
    version: u16,
    random: u64,
    tick: u64,
    kind: WeatherKind,
    from: Conditions,
    to: Conditions,
    transition_start: u64,
    transition_end: u64,
    next_change: u64,
    automatic: bool,
    forced_temperature: Option<f32>,
}

/// Simulation state for weather, using a random stream independent from gameplay.
#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    config: Arc<WeatherConfig>,
    state: WeatherCheckpoint,
}

impl Conditions {
    fn valid(self) -> bool {
        [self.cloud, self.humidity, self.rain, self.snow]
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
            && (20.0..=32_000.0).contains(&self.visibility)
            && (-25.0..=25.0).contains(&self.temperature_offset)
            && self
                .wind
                .into_iter()
                .all(|component| (-50.0..=50.0).contains(&component))
    }
}

impl Weather {
    /// Start clear with the same weather seed for every client of this world.
    pub fn new(config: WeatherConfig, world_seed: u64) -> Result<Self, &'static str> {
        config.validate()?;
        let kind = WeatherKind::Clear;
        let sample = Conditions::from(config.profiles[kind as usize], kind, 0.0);
        let mut weather = Self {
            config: Arc::new(config),
            state: WeatherCheckpoint {
                version: 1,
                random: world_seed ^ 0xc934_2990_bbf4_0a01,
                tick: 0,
                kind,
                from: sample,
                to: sample,
                transition_start: 0,
                transition_end: 0,
                next_change: 0,
                automatic: true,
                forced_temperature: None,
            },
        };
        weather.state.next_change = weather.duration(weather.config.hold_seconds);
        Ok(weather)
    }

    pub(crate) fn definition(&self) -> &WeatherConfig {
        &self.config
    }

    /// Save the exact point in the transition and its independent random stream.
    pub fn checkpoint(&self) -> WeatherCheckpoint {
        self.state.clone()
    }

    /// Restore a checkpoint under the validated weather table.
    pub fn restore(config: WeatherConfig, state: WeatherCheckpoint) -> Result<Self, &'static str> {
        config.validate()?;
        if state.version != 1
            || !state.from.valid()
            || !state.to.valid()
            || state.transition_start > state.tick
            || state.transition_end < state.transition_start
            || state.transition_end - state.transition_start > 120 * HZ
            || (state.automatic
                && (state.next_change < state.tick.max(state.transition_end)
                    || state.next_change - state.tick > 1_920 * HZ))
            || state
                .forced_temperature
                .is_some_and(|value| !(-70.0..=65.0).contains(&value))
        {
            return Err("Некорректное сохранение погоды");
        }
        Ok(Self {
            config: Arc::new(config),
            state,
        })
    }

    /// Explicit temperature, or None to resume the seasonal definition.
    pub fn set_temperature(&mut self, value: Option<f32>) -> Result<(), &'static str> {
        if value.is_some_and(|value| !(-70.0..=65.0).contains(&value)) {
            return Err("Некорректная температура");
        }
        self.state.forced_temperature = value;
        Ok(())
    }

    /// Change the weather smoothly from the actual displayed conditions.
    pub fn force(
        &mut self,
        target: WeatherKind,
        date: Date,
        hour: f64,
    ) -> Result<(), &'static str> {
        let base = self.base_temperature(date, hour)?;
        if target == WeatherKind::Snow && !self.snow_allowed(base) {
            return Err("Для снега температура должна быть ниже +1 °C");
        }
        self.begin(target);
        self.state.automatic = false;
        Ok(())
    }

    /// Restore the normal automatic cadence after a manual setting.
    pub fn automatic(&mut self) {
        self.state.automatic = true;
        let hold = self.duration(self.config.hold_seconds);
        self.state.next_change = self
            .state
            .tick
            .max(self.state.transition_end)
            .saturating_add(hold);
    }

    /// Advance by one actual server step, regardless of the game clock's speed.
    pub fn step(&mut self, date: Date, hour: f64) -> Result<WeatherSample, &'static str> {
        let base = self.base_temperature(date, hour)?;
        self.state.tick = self
            .state
            .tick
            .checked_add(1)
            .ok_or("Счётчик погоды исчерпан")?;
        if self.state.automatic && self.state.tick >= self.state.next_change {
            let target = self.next_kind(date, base);
            self.begin(target);
            let hold = self.duration(self.config.hold_seconds);
            self.state.next_change = self.state.transition_end.saturating_add(hold);
        }
        Ok(self.sample(base))
    }

    /// Read current conditions without consuming a random number or a step.
    pub fn current(&self, date: Date, hour: f64) -> Result<WeatherSample, &'static str> {
        Ok(self.sample(self.base_temperature(date, hour)?))
    }

    fn base_temperature(&self, date: Date, hour: f64) -> Result<f32, &'static str> {
        if !hour.is_finite() || !(0.0..24.0).contains(&hour) {
            return Err("Некорректный час погоды");
        }
        let (_, month, day) = date.parts();
        let index = usize::from(month - 1);
        let current = self.config.monthly_temperature_c[index];
        let following = self.config.monthly_temperature_c[(index + 1) % 12];
        let delta = (f64::from(day - 1) + hour / 24.0) as f32 / f32::from(date.days_in_month());
        let daily = ((hour - 15.0) * std::f64::consts::TAU / 24.0).cos() as f32;
        Ok((following - current) * delta + current + daily * self.config.daily_amplitude_c)
    }

    fn snow_allowed(&self, base: f32) -> bool {
        self.state
            .forced_temperature
            .unwrap_or(base + self.config.profiles[WeatherKind::Snow as usize].temperature_offset_c)
            < 1.0
    }

    fn next_kind(&mut self, date: Date, base: f32) -> WeatherKind {
        let (_, month, _) = date.parts();
        let table = if (4..=9).contains(&month) {
            &self.config.warm
        } else {
            &self.config.cold
        };
        let mut weights = table[self.state.kind as usize];
        weights[self.state.kind as usize] = 0;
        if !self.snow_allowed(base) {
            weights[WeatherKind::Snow as usize] = 0;
        }
        let total = weights.into_iter().map(u64::from).sum::<u64>();
        let mut draw = self.random() % total;
        for (kind, weight) in KINDS.into_iter().zip(weights) {
            let weight = u64::from(weight);
            if draw < weight {
                return kind;
            }
            draw -= weight;
        }
        self.state.kind
    }

    fn begin(&mut self, target: WeatherKind) {
        self.state.from = self.condition();
        let angle = (self.random() >> 40) as f32 * (std::f32::consts::TAU / 16_777_216.0);
        self.state.to = Conditions::from(self.config.profiles[target as usize], target, angle);
        self.state.kind = target;
        self.state.transition_start = self.state.tick;
        let duration = self.duration(self.config.transition_seconds);
        self.state.transition_end = self.state.tick.saturating_add(duration);
    }

    fn condition(&self) -> Conditions {
        let duration = self.state.transition_end - self.state.transition_start;
        if duration == 0 || self.state.tick >= self.state.transition_end {
            return self.state.to;
        }
        let t = (self.state.tick - self.state.transition_start) as f32 / duration as f32;
        self.state
            .from
            .transition(self.state.to, t * t * (3.0 - 2.0 * t))
    }

    fn sample(&self, base: f32) -> WeatherSample {
        let condition = self.condition();
        let temperature = self
            .state
            .forced_temperature
            .unwrap_or(base + condition.temperature_offset)
            .clamp(-70.0, 65.0);
        let snow = if temperature < 1.0 {
            condition.snow
        } else {
            0.0
        };
        WeatherSample {
            kind: self.state.kind,
            cloud: condition.cloud,
            humidity: condition.humidity,
            rain: (condition.rain + condition.snow - snow).clamp(0.0, 1.0),
            snow,
            wind_xz_mps: condition.wind,
            visibility_m: condition.visibility,
            temperature_c: temperature,
        }
    }

    fn duration(&mut self, [low, high]: [u16; 2]) -> u64 {
        let steps = u64::from(high - low) * HZ + 1;
        u64::from(low) * HZ + self.random() % steps
    }

    fn random(&mut self) -> u64 {
        self.state.random = self.state.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.state.random;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
}
