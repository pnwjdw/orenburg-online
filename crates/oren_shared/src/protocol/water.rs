//! Contact with a sampled water column, replicated alongside the character.
use super::{ProtocolError, Validate};
use serde::{Deserialize, Serialize};

/// Locomotion chosen by the authoritative capsule motor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaterMode {
    /// Feet in water, supported by the bed.
    Wading,
    /// Buoyant near the surface.
    Swimming,
    /// Swimming beneath the surface or descending.
    Diving,
}

/// A transient sample for character pose, camera, sound and the air gauge.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaterState {
    /// The current movement, independent of the client's input bindings.
    pub mode: WaterMode,
    /// World-space Y in metres, from the water facet over the sampled bed.
    pub surface_y: f32,
    /// Vertical distance in metres from the surface to the bed.
    pub depth_m: f32,
    /// Remaining air normalized to the inclusive interval from zero to one.
    pub oxygen: f32,
}

impl Validate for WaterState {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !(0.0..=1.0).contains(&self.oxygen)
            || !(0.0..=100_000.0).contains(&self.depth_m)
            || !(0.0..=1_000_000.0).contains(&self.surface_y.abs())
            || self.depth_m == 0.0 && self.mode != WaterMode::Wading
        {
            return Err(ProtocolError::InvalidInput("состояние персонажа в воде"));
        }
        Ok(())
    }
}
