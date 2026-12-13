//! A single coalesced climate slot beside the independently coalesced world.

use oren_env::{ClimateSample, weather::WeatherKind};
use oren_shared::{
    AtmosphereSnapshot, CLIMATE_INTERVAL_TICKS, ClimateAir, ClimateFrame, ClimateSurfaces,
    ClimateWeather, EventTime,
};

#[derive(Default)]
pub(super) struct ClimateOutbox {
    last_sampled: Option<u64>,
    pending: Option<ClimateFrame>,
}

impl ClimateOutbox {
    pub(super) fn sample(&mut self, time: EventTime, weather: ClimateSample) {
        // Keep the newest authoritative sample in the single slot during
        // backpressure. The lower cadence applies to successful delivery.
        if self.pending.is_some()
            || self
                .last_sampled
                .is_none_or(|last| time.tick.saturating_sub(last) >= CLIMATE_INTERVAL_TICKS)
        {
            self.last_sampled = Some(time.tick);
            self.pending = Some(ClimateFrame {
                time,
                atmosphere: atmosphere(weather),
                air: ClimateAir {
                    kind: match weather.air.kind {
                        WeatherKind::Clear => ClimateWeather::Clear,
                        WeatherKind::PartlyCloudy => ClimateWeather::PartlyCloudy,
                        WeatherKind::Overcast => ClimateWeather::Overcast,
                        WeatherKind::Rain => ClimateWeather::Rain,
                        WeatherKind::Storm => ClimateWeather::Storm,
                        WeatherKind::Fog => ClimateWeather::Fog,
                        WeatherKind::Snow => ClimateWeather::Snow,
                    },
                    rain: weather.air.rain,
                    snow: weather.air.snow,
                    wind_xz_mps: weather.air.wind_xz_mps,
                    temperature_c: weather.air.temperature_c,
                },
                surfaces: ClimateSurfaces {
                    asphalt: weather.asphalt.layers().into(),
                    puddle_asphalt: weather.puddle_asphalt.layers().into(),
                    paving: weather.paving.layers().into(),
                    ground: weather.ground.layers().into(),
                    metal: weather.metal.layers().into(),
                },
            });
        }
    }

    pub(super) fn pending(&self) -> Option<ClimateFrame> {
        self.pending
    }

    pub(super) fn sent(&mut self) {
        self.pending = None;
    }
}

pub(super) fn atmosphere(weather: ClimateSample) -> AtmosphereSnapshot {
    AtmosphereSnapshot {
        sun_direction: weather.sun.direction.map(|axis| axis as f32),
        cloud: weather.air.cloud,
        humidity: weather.air.humidity,
        visibility_m: weather.air.visibility_m,
    }
}
