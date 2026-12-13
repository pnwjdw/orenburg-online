//! Continuous water, snow and ice on surfaces, advanced by server ticks.

use super::weather::WeatherSample;
use serde::{Deserialize, Serialize};

const STEP_SECONDS: f32 = 1.0 / oren_shared::SIMULATION_HZ as f32;

/// Profiles for the materials whose wetness or drainage behaves differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Material {
    /// Coarse asphalt.
    Asphalt,
    /// Paving slabs or smooth concrete.
    Paving,
    /// Loose soil or grass.
    Ground,
    /// Roofs, stairs and other exposed metal.
    Metal,
}

impl Material {
    fn drainage(self) -> f32 {
        match self {
            Self::Asphalt => 0.35,
            Self::Paving => 0.54,
            Self::Ground => 0.87,
            Self::Metal => 0.74,
        }
    }
}

/// Physical accumulations for one location, all as fractions of local capacity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accumulation {
    water: f32,
    puddle: f32,
    snow: f32,
    ice: f32,
}

impl Accumulation {
    /// Film, below-surface pooling, snow cover and frozen coverage.
    pub fn layers(self) -> [f32; 4] {
        [self.water, self.puddle, self.snow, self.ice]
    }

    /// Continuous value for the existing dry/wet tire profile interpolation.
    pub fn road_wetness(self) -> f32 {
        (self.water * 0.78 + self.puddle * 0.22).clamp(0.0, 1.0)
    }

    /// Advance the water film, pooled water and temperature-dependent snow and ice.
    /// Low spots map to higher capacity [0, 1], which changes dry-out independently
    /// from surface evaporation.
    pub fn advance(
        &mut self,
        material: Material,
        low_spot: f32,
        weather: WeatherSample,
    ) -> Result<(), &'static str> {
        self.advance_exposed(material, low_spot, 0.0, weather)
    }

    /// Advance an exposed surface with actual direct sunlight from zero to one.
    pub(crate) fn advance_exposed(
        &mut self,
        material: Material,
        low_spot: f32,
        sunlight: f32,
        weather: WeatherSample,
    ) -> Result<(), &'static str> {
        if ![
            low_spot,
            sunlight,
            weather.rain,
            weather.snow,
            weather.humidity,
        ]
        .into_iter()
        .all(|value| (0.0..=1.0).contains(&value))
            || !weather.wind_xz_mps.into_iter().all(f32::is_finite)
            || !(-70.0..=65.0).contains(&weather.temperature_c)
        {
            return Err("Некорректные данные поверхности");
        }
        let drainage = material.drainage();
        let warmth = (weather.temperature_c + 8.0).clamp(0.0, 40.0) / 40.0;
        let air = weather.wind_xz_mps[0]
            .hypot(weather.wind_xz_mps[1])
            .clamp(0.0, 25.0)
            / 25.0;
        let evaporation = (0.14 + warmth * 0.48 + air * 0.28 + sunlight * 0.28)
            * (1.0 - weather.humidity).max(0.04);
        let warm = weather.temperature_c.clamp(0.0, 20.0) * 0.000_45 * STEP_SECONDS;
        let cold = (-weather.temperature_c).clamp(0.0, 20.0) * 0.000_9 * STEP_SECONDS;

        let incoming_snow = if weather.temperature_c < 1.0 {
            weather.snow
        } else {
            0.0
        };
        let rain = weather.rain + weather.snow - incoming_snow;
        self.snow = (self.snow + incoming_snow * 0.0024 * STEP_SECONDS).min(1.0);
        let melted_snow = self.snow.min(warm);
        self.snow -= melted_snow;
        let melted_ice = self.ice.min(warm);
        self.ice -= melted_ice;
        self.water += rain * 0.009 * STEP_SECONDS + (melted_snow + melted_ice) * 0.70;

        let runoff = (self.water - 0.54).max(0.0) * 0.009 * STEP_SECONDS;
        let surplus = runoff + (self.water - 1.0).max(0.0);
        self.water = (self.water - surplus).max(0.0);
        self.puddle = (self.puddle + surplus * low_spot).min(low_spot);

        let freezing = cold.min(self.water + self.puddle);
        let pooled_freeze = self.puddle.min(freezing * 0.45);
        let film_freeze = self.water.min(freezing - pooled_freeze);
        self.ice = (self.ice + pooled_freeze + film_freeze).min(1.0);
        self.puddle -= pooled_freeze;
        self.water -= film_freeze;

        self.water = (self.water - evaporation * drainage * 0.008 * STEP_SECONDS).clamp(0.0, 1.0);
        self.puddle =
            (self.puddle - evaporation * drainage * 0.000_9 * STEP_SECONDS).clamp(0.0, low_spot);
        Ok(())
    }
}
