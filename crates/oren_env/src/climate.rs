//! Authoritative seasonal conditions and representative exposed surfaces.

use super::{
    EnvironmentError,
    sun::{Date, SolarSite, Sun},
    surfaces::{Accumulation, Material},
    weather::{Weather, WeatherCheckpoint, WeatherConfig, WeatherKind, WeatherSample},
};
use serde::{Deserialize, Serialize};

const EXPOSURES: [(Material, f32); 5] = [
    (Material::Asphalt, 0.0),
    (Material::Asphalt, 0.85),
    (Material::Paving, 0.20),
    (Material::Ground, 0.31),
    (Material::Metal, 0.10),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedClimate {
    date: (u16, u8, u8),
    definition: WeatherConfig,
    weather: WeatherCheckpoint,
    exposures: [Accumulation; EXPOSURES.len()],
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Climate {
    date: Date,
    weather: Weather,
    exposures: [Accumulation; EXPOSURES.len()],
}

/// Read-only authoritative lighting, air conditions and exposed material layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClimateSample {
    /// Gregorian date used for the sky and seasonal choices.
    pub date: Date,
    /// Solar direction and angles in the game coordinate system.
    pub sun: Sun,
    /// Shared current weather interpolated on the simulation clock.
    pub air: WeatherSample,
    /// Asphalt away from depressions.
    pub asphalt: Accumulation,
    /// Asphalt in a low area.
    pub puddle_asphalt: Accumulation,
    /// Representative paving layers.
    pub paving: Accumulation,
    /// Representative layers on loose ground.
    pub ground: Accumulation,
    /// Representative layers on exposed metal.
    pub metal: Accumulation,
}

impl Climate {
    pub(crate) fn new(
        date: Date,
        definition: WeatherConfig,
        world_seed: u64,
    ) -> Result<Self, EnvironmentError> {
        let weather = Weather::new(definition, world_seed).map_err(EnvironmentError::Invalid)?;
        Ok(Self {
            date,
            weather,
            exposures: [Accumulation::default(); EXPOSURES.len()],
        })
    }

    pub(crate) fn restore(checkpoint: SavedClimate) -> Result<Self, EnvironmentError> {
        let (year, month, day) = checkpoint.date;
        let date =
            Date::new(year, month, day).ok_or(EnvironmentError::Invalid("дата сохранения"))?;
        for (layer, (_, capacity)) in checkpoint.exposures.iter().zip(EXPOSURES) {
            let [film, pool, snow, ice] = layer.layers();
            if ![film, snow, ice]
                .into_iter()
                .all(|value| (0.0..=1.0).contains(&value))
                || !(0.0..=capacity).contains(&pool)
            {
                return Err(EnvironmentError::Invalid("слои поверхности"));
            }
        }
        let weather = Weather::restore(checkpoint.definition, checkpoint.weather)
            .map_err(EnvironmentError::Invalid)?;
        Ok(Self {
            date,
            weather,
            exposures: checkpoint.exposures,
        })
    }

    pub(crate) fn save(&self) -> SavedClimate {
        SavedClimate {
            date: self.date.parts(),
            definition: self.weather.definition().clone(),
            weather: self.weather.checkpoint(),
            exposures: self.exposures,
        }
    }

    pub(crate) fn set_date(&mut self, date: Date) {
        self.date = date;
    }

    pub(crate) fn force(&mut self, kind: WeatherKind, hour: f64) -> Result<(), EnvironmentError> {
        self.weather
            .force(kind, self.date, hour)
            .map_err(EnvironmentError::Invalid)
    }

    pub(crate) fn automatic(&mut self) {
        self.weather.automatic();
    }

    pub(crate) fn set_temperature(
        &mut self,
        temperature: Option<f32>,
    ) -> Result<(), EnvironmentError> {
        self.weather
            .set_temperature(temperature)
            .map_err(EnvironmentError::Invalid)
    }

    pub(crate) fn replace_definition(
        &mut self,
        definition: WeatherConfig,
    ) -> Result<(), EnvironmentError> {
        self.weather = Weather::restore(definition, self.weather.checkpoint())
            .map_err(EnvironmentError::Invalid)?;
        Ok(())
    }

    pub(crate) fn advance(&mut self, days: u64, hour: f64) -> Result<(), EnvironmentError> {
        let date = if days == 0 {
            self.date
        } else {
            self.date
                .after_days(days)
                .ok_or(EnvironmentError::DayExhausted)?
        };
        let sun = sun_at(date, hour)?;
        let mut weather = self.weather.clone();
        let air = weather
            .step(date, hour)
            .map_err(EnvironmentError::Invalid)?;
        let sunlight = sun.direction[1].clamp(0.0, 1.0) as f32 * (1.0 - 0.85 * air.cloud);
        let mut next = self.exposures;
        for (layer, (material, capacity)) in next.iter_mut().zip(EXPOSURES) {
            layer
                .advance_exposed(material, capacity, sunlight, air)
                .map_err(EnvironmentError::Invalid)?;
        }
        self.date = date;
        self.weather = weather;
        self.exposures = next;
        Ok(())
    }

    pub(crate) fn sample(&self, hour: f64) -> Result<ClimateSample, EnvironmentError> {
        let [asphalt, puddle_asphalt, paving, ground, metal] = self.exposures;
        Ok(ClimateSample {
            date: self.date,
            sun: sun_at(self.date, hour)?,
            air: self
                .weather
                .current(self.date, hour)
                .map_err(EnvironmentError::Invalid)?,
            asphalt,
            puddle_asphalt,
            paving,
            ground,
            metal,
        })
    }
}

fn sun_at(date: Date, hour: f64) -> Result<Sun, EnvironmentError> {
    SolarSite::ORENBURG
        .sun(date, hour)
        .ok_or(EnvironmentError::Invalid("час солнечного освещения"))
}
