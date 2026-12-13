//! Bounded climate samples, independent of world snapshot size.

use super::{AtmosphereSnapshot, EventTime, ProtocolError, Validate};
use serde::{Deserialize, Serialize};

/// Regular climate cadence in authoritative 60 Hz ticks.
pub const CLIMATE_INTERVAL_TICKS: u64 = 6;

/// Authored weather category. Continuous values still describe the live transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClimateWeather {
    /// Open sky.
    Clear,
    /// Clouds with openings.
    PartlyCloudy,
    /// Mostly covered sky.
    Overcast,
    /// Liquid precipitation.
    Rain,
    /// Heavy rain and wind.
    Storm,
    /// Low ground visibility.
    Fog,
    /// Snow in cold air.
    Snow,
}

/// Directional weather and precipitation at one authoritative tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClimateAir {
    /// Current or incoming authored weather category.
    pub kind: ClimateWeather,
    /// Liquid precipitation between zero and one.
    pub rain: f32,
    /// Snow intensity between zero and one.
    pub snow: f32,
    /// Horizontal wind in signed X/Z metres per second.
    pub wind_xz_mps: [f32; 2],
    /// Ambient temperature in degrees Celsius.
    pub temperature_c: f32,
}

impl Validate for ClimateAir {
    fn validate(&self) -> Result<(), ProtocolError> {
        let [x, z] = self.wind_xz_mps;
        if !unit(self.rain)
            || !unit(self.snow)
            || self.rain + self.snow > 1.0 + 4.0 * f32::EPSILON
            || !(0.0..=50.001).contains(&x.hypot(z))
            || !(-70.0..=65.0).contains(&self.temperature_c)
            || (self.temperature_c >= 1.0 && self.snow != 0.0)
        {
            return Err(ProtocolError::InvalidInput("осадки, ветер или температура"));
        }
        Ok(())
    }
}

/// Exposed material conditions normalized to their local capacities.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClimateSurfaceLayers {
    /// Water film on the material.
    pub film: f32,
    /// Water pooled in local depressions.
    pub puddle: f32,
    /// Snow cover.
    pub snow: f32,
    /// Ice coverage.
    pub ice: f32,
}

impl From<[f32; 4]> for ClimateSurfaceLayers {
    fn from([film, puddle, snow, ice]: [f32; 4]) -> Self {
        Self {
            film,
            puddle,
            snow,
            ice,
        }
    }
}

impl Validate for ClimateSurfaceLayers {
    fn validate(&self) -> Result<(), ProtocolError> {
        if [self.film, self.puddle, self.snow, self.ice]
            .into_iter()
            .all(unit)
        {
            Ok(())
        } else {
            Err(ProtocolError::InvalidInput(
                "климатические слои поверхности",
            ))
        }
    }
}

/// Representative conditions from the same server weather and sunlight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClimateSurfaces {
    /// Asphalt with free drainage.
    pub asphalt: ClimateSurfaceLayers,
    /// Asphalt in low areas where water can accumulate.
    pub puddle_asphalt: ClimateSurfaceLayers,
    /// Paving and concrete.
    pub paving: ClimateSurfaceLayers,
    /// Loose soil and grass.
    pub ground: ClimateSurfaceLayers,
    /// Exposed metal.
    pub metal: ClimateSurfaceLayers,
}

impl Validate for ClimateSurfaces {
    fn validate(&self) -> Result<(), ProtocolError> {
        [
            self.asphalt,
            self.puddle_asphalt,
            self.paving,
            self.ground,
            self.metal,
        ]
        .iter()
        .try_for_each(Validate::validate)
    }
}

/// A coalescible atmosphere and material message tied to the fixed-step world.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClimateFrame {
    /// Clock from the same captured environmental sample.
    pub time: EventTime,
    /// Solar direction, cloud, humidity and visibility matching the compact snapshot.
    pub atmosphere: AtmosphereSnapshot,
    /// Current temperature, wind and precipitation.
    pub air: ClimateAir,
    /// Representative material layers.
    pub surfaces: ClimateSurfaces,
}

impl Validate for ClimateFrame {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.time.validate()?;
        self.atmosphere.validate()?;
        self.air.validate()?;
        self.surfaces.validate()
    }
}

fn unit(value: f32) -> bool {
    (0.0..=1.0).contains(&value)
}
