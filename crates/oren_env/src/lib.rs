//! Authoritative fixed-step world clock and saveable deterministic random stream.
//! No renderer, window, audio, wall-clock time, or platform RNG is used here.

mod climate;
pub mod sun;
pub mod surfaces;
pub mod weather;

pub use climate::ClimateSample;

use climate::{Climate, SavedClimate};
use sun::Date;
use weather::{WeatherConfig, WeatherKind};

use bevy_app::{App, FixedUpdate, Plugin};
use bevy_ecs::{prelude::*, schedule::SystemSet};
use oren_shared::SIMULATION_HZ;
use serde::{Deserialize, Serialize};

/// Current configuration and saved-state schema.
pub const ENVIRONMENT_VERSION: u16 = 1;
const DAY_SECONDS: f64 = 86_400.0;
const MAX_DAY_DURATION: f64 = DAY_SECONDS * 365.0;
const MAX_TIME_MULTIPLIER: f64 = 1000.0;

/// Data-driven clock defaults; validation happens before state construction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentConfig {
    /// Schema version, independent of the wire protocol.
    pub version: u16,
    /// Initial reproducible world seed, including zero.
    pub world_seed: u64,
    /// Starting hour in [0, 24).
    pub initial_hour: f64,
    /// Gregorian starting date as (year, month, day), optional in older data.
    #[serde(default = "default_initial_date")]
    pub initial_date: (u16, u8, u8),
    /// Real seconds per game day at multiplier one, from 1 to one year.
    pub day_duration_seconds: f64,
    /// Finite speed in [0, 1000]; zero freezes time but not simulation ticks.
    pub time_multiplier: f64,
}

fn default_initial_date() -> (u16, u8, u8) {
    Date::ORENBURG_START.parts()
}

impl EnvironmentConfig {
    /// Parse and validate an editable RON definition.
    pub fn from_ron(text: &str) -> Result<Self, EnvironmentError> {
        let config: Self =
            ron::from_str(text).map_err(|error| EnvironmentError::Format(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    /// Load the packaged definition, also available to headless tools.
    pub fn bundled() -> Result<Self, EnvironmentError> {
        Self::from_ron(include_str!("../../../data/environment.ron"))
    }

    /// Reject unsupported versions and non-finite or out-of-range tunables.
    pub fn validate(&self) -> Result<(), EnvironmentError> {
        validate_version(self.version)?;
        validate_hour(self.initial_hour)?;
        self.date()?;
        validate_duration(self.day_duration_seconds)?;
        validate_multiplier(self.time_multiplier)
    }

    fn date(&self) -> Result<Date, EnvironmentError> {
        let (year, month, day) = self.initial_date;
        Date::new(year, month, day).ok_or(EnvironmentError::Invalid("начальная дата"))
    }
}

/// A rejected definition, saved state, command value, or exhausted counter.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvironmentError {
    /// The file belongs to an unsupported schema and must be migrated explicitly.
    #[error("Версия окружения {0} не поддерживается")]
    Version(u16),
    /// A numeric value violates a documented invariant.
    #[error("Некорректное окружение: {0}")]
    Invalid(&'static str),
    /// RON or another persistence codec could not read the definition.
    #[error("Ошибка формата окружения: {0}")]
    Format(String),
    /// The monotonic simulation tick counter cannot wrap.
    #[error("Счётчик шагов симуляции исчерпан")]
    TickExhausted,
    /// The elapsed-day counter cannot wrap.
    #[error("Счётчик игровых дней исчерпан")]
    DayExhausted,
}

fn validate_version(version: u16) -> Result<(), EnvironmentError> {
    if version != ENVIRONMENT_VERSION {
        return Err(EnvironmentError::Version(version));
    }
    Ok(())
}

fn validate_hour(hour: f64) -> Result<(), EnvironmentError> {
    if !hour.is_finite() || !(0.0..24.0).contains(&hour) {
        return Err(EnvironmentError::Invalid(
            "час должен быть от 0 до 24 (не включая 24)",
        ));
    }
    Ok(())
}

fn validate_duration(duration: f64) -> Result<(), EnvironmentError> {
    if !duration.is_finite() || !(1.0..=MAX_DAY_DURATION).contains(&duration) {
        return Err(EnvironmentError::Invalid(
            "длительность суток вне диапазона 1–31536000 с",
        ));
    }
    Ok(())
}

fn validate_multiplier(multiplier: f64) -> Result<(), EnvironmentError> {
    if !multiplier.is_finite() || !(0.0..=MAX_TIME_MULTIPLIER).contains(&multiplier) {
        return Err(EnvironmentError::Invalid(
            "скорость времени должна быть от 0 до 1000",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvironmentState {
    version: u16,
    tick: u64,
    day: u64,
    seconds: f64,
    day_duration_seconds: f64,
    time_multiplier: f64,
    world_seed: u64,
    random_state: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    climate: Option<SavedClimate>,
}

/// Validated simulation-owned clock and RNG. Serialization includes every field
/// needed to continue the same random stream and fixed-step clock after loading.
#[derive(Debug, Clone, PartialEq, Resource, Serialize, Deserialize)]
#[serde(try_from = "EnvironmentState", into = "EnvironmentState")]
pub struct Environment {
    state: EnvironmentState,
    climate: Climate,
}

impl TryFrom<EnvironmentState> for Environment {
    type Error = EnvironmentError;

    fn try_from(mut state: EnvironmentState) -> Result<Self, Self::Error> {
        validate_version(state.version)?;
        if !state.seconds.is_finite() || !(0.0..DAY_SECONDS).contains(&state.seconds) {
            return Err(EnvironmentError::Invalid("секунды суток вне диапазона"));
        }
        validate_duration(state.day_duration_seconds)?;
        validate_multiplier(state.time_multiplier)?;
        let climate = match state.climate.take() {
            Some(saved) => Climate::restore(saved)?,
            None => Climate::new(
                Date::ORENBURG_START
                    .after_days(state.day)
                    .ok_or(EnvironmentError::DayExhausted)?,
                bundled_weather()?,
                state.world_seed,
            )?,
        };
        Ok(Self { state, climate })
    }
}

impl From<Environment> for EnvironmentState {
    fn from(environment: Environment) -> Self {
        let mut state = environment.state;
        state.climate = Some(environment.climate.save());
        state
    }
}

impl Environment {
    /// Start a new authoritative world, validating before constructing it.
    pub fn new(config: &EnvironmentConfig) -> Result<Self, EnvironmentError> {
        Self::with_weather(config, bundled_weather()?)
    }

    /// Start a world using an already loaded weather definition.
    pub fn with_weather(
        config: &EnvironmentConfig,
        weather: WeatherConfig,
    ) -> Result<Self, EnvironmentError> {
        config.validate()?;
        let climate = Climate::new(config.date()?, weather, config.world_seed)?;
        let state = EnvironmentState {
            version: ENVIRONMENT_VERSION,
            tick: 0,
            day: 0,
            seconds: config.initial_hour * 3600.0,
            day_duration_seconds: config.day_duration_seconds,
            time_multiplier: config.time_multiplier,
            world_seed: config.world_seed,
            random_state: config.world_seed,
            climate: None,
        };
        Ok(Self { state, climate })
    }

    /// Read shared weather, solar direction and exposed-surface conditions.
    pub fn climate(&self) -> Result<ClimateSample, EnvironmentError> {
        self.climate.sample(self.hour())
    }

    /// Switch to a valid game date while preserving clock, weather and surface layers.
    pub fn set_date(&mut self, date: Date) {
        self.climate.set_date(date);
    }

    /// Blend from the current weather to a requested state.
    pub fn set_weather(&mut self, kind: WeatherKind) -> Result<(), EnvironmentError> {
        self.climate.force(kind, self.hour())
    }

    /// Resume the scheduled automatic sequence from the current conditions.
    pub fn automatic_weather(&mut self) {
        self.climate.automatic();
    }

    /// Override the seasonal temperature, or resume it with None.
    pub fn set_temperature(&mut self, value: Option<f32>) -> Result<(), EnvironmentError> {
        self.climate.set_temperature(value)
    }

    /// Update the transition table while retaining the running weather and RNG.
    pub fn set_weather_definition(
        &mut self,
        definition: WeatherConfig,
    ) -> Result<(), EnvironmentError> {
        self.climate.replace_definition(definition)
    }

    /// Continue a saved clock, date, weather and random stream. The fixed-step
    /// counter keeps running from now: network sequencing never goes back.
    pub fn resume_from(&mut self, saved: Environment) {
        let tick = self.state.tick;
        *self = saved;
        self.state.tick = tick;
    }

    /// Number of successfully completed 60 Hz steps.
    pub fn tick(&self) -> u64 {
        self.state.tick
    }

    /// Number of completed game midnights since world creation.
    pub fn day(&self) -> u64 {
        self.state.day
    }

    /// Current game hour in [0, 24), for simulation calculations.
    pub fn hour(&self) -> f64 {
        self.state.seconds / 3600.0
    }

    /// Snapshot-compatible hour; rounding can never produce an invalid 24.0.
    pub fn snapshot_hour(&self) -> f32 {
        (self.hour() as f32).min(24.0_f32.next_down())
    }

    /// The original seed, retained independently of the current random state.
    pub fn world_seed(&self) -> u64 {
        self.state.world_seed
    }

    /// Current speed relative to the configured day duration.
    pub fn time_multiplier(&self) -> f64 {
        self.state.time_multiplier
    }

    /// Current real seconds per game day before the speed multiplier.
    pub fn day_duration_seconds(&self) -> f64 {
        self.state.day_duration_seconds
    }

    /// Atomically replace validated timing definitions, preserving clock/date/RNG.
    pub fn set_timing(
        &mut self,
        day_duration_seconds: f64,
        multiplier: f64,
    ) -> Result<(), EnvironmentError> {
        validate_duration(day_duration_seconds)?;
        validate_multiplier(multiplier)?;
        self.state.day_duration_seconds = day_duration_seconds;
        self.state.time_multiplier = multiplier;
        Ok(())
    }

    /// Apply an authoritative /time value without resetting ticks or the date.
    pub fn set_hour(&mut self, hour: f64) -> Result<(), EnvironmentError> {
        validate_hour(hour)?;
        let seconds = hour * 3600.0;
        // The largest valid hour can round up during unit conversion.
        self.state.seconds = seconds.min(DAY_SECONDS.next_down());
        Ok(())
    }

    /// Apply an authoritative /timespeed value without resetting the clock.
    pub fn set_time_multiplier(&mut self, multiplier: f64) -> Result<(), EnvironmentError> {
        validate_multiplier(multiplier)?;
        self.state.time_multiplier = multiplier;
        Ok(())
    }

    /// Advance exactly one simulation step. Overflow never partially mutates state.
    pub fn advance_fixed_step(&mut self) -> Result<(), EnvironmentError> {
        let tick = self
            .state
            .tick
            .checked_add(1)
            .ok_or(EnvironmentError::TickExhausted)?;
        let delta = (DAY_SECONDS / self.state.day_duration_seconds) * self.state.time_multiplier
            / f64::from(SIMULATION_HZ);
        let total = self.state.seconds + delta;
        let crossed_days = (total / DAY_SECONDS).floor() as u64;
        let day = self
            .state
            .day
            .checked_add(crossed_days)
            .ok_or(EnvironmentError::DayExhausted)?;
        let seconds = total.rem_euclid(DAY_SECONDS);
        self.climate.advance(crossed_days, seconds / 3600.0)?;
        self.state.tick = tick;
        self.state.day = day;
        self.state.seconds = seconds;
        Ok(())
    }

    /// Next deterministic SplitMix64 value. This stream is for gameplay, not secrets.
    pub fn next_random_u64(&mut self) -> u64 {
        self.state.random_state = self.state.random_state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.state.random_state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }
}

fn bundled_weather() -> Result<WeatherConfig, EnvironmentError> {
    WeatherConfig::bundled().map_err(EnvironmentError::Format)
}

/// Explicit schedule label for consumers that must run before/after the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, SystemSet)]
pub struct EnvironmentStep;

/// Latched clock failure. The simulation owner must log and handle this error.
/// The owner handles recovery by restoring state and explicitly replacing this resource.
#[derive(Debug, Default, Resource)]
pub struct ClockFault(Option<EnvironmentError>);

impl ClockFault {
    /// Inspect the failure without clearing it or silently resuming the clock.
    pub fn error(&self) -> Option<&EnvironmentError> {
        self.0.as_ref()
    }
}

/// Installs only core ECS resources and a FixedUpdate system; no TimePlugin/GPU.
#[derive(Clone)]
pub struct EnvironmentPlugin {
    initial: Environment,
}

impl EnvironmentPlugin {
    /// Validate configuration at startup rather than inside a running schedule.
    pub fn new(config: &EnvironmentConfig) -> Result<Self, EnvironmentError> {
        Ok(Self {
            initial: Environment::new(config)?,
        })
    }

    /// Validate and install a separate authored weather definition.
    pub fn with_weather(
        config: &EnvironmentConfig,
        weather: WeatherConfig,
    ) -> Result<Self, EnvironmentError> {
        Ok(Self {
            initial: Environment::with_weather(config, weather)?,
        })
    }
}

impl Plugin for EnvironmentPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.initial.clone())
            .init_resource::<ClockFault>()
            .add_systems(FixedUpdate, advance_environment.in_set(EnvironmentStep));
    }
}

fn advance_environment(mut environment: ResMut<Environment>, mut fault: ResMut<ClockFault>) {
    if fault.0.is_none()
        && let Err(error) = environment.advance_fixed_step()
    {
        fault.0 = Some(error);
    }
}
