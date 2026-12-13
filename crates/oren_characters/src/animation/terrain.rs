//! Bounded terrain queries and sole-contact solve parameters.

use serde::{Deserialize, Serialize};

/// Terrain-contact settings independent of authored motion clocks and physical movement.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainConfig {
    /// Requested positive separation between the actual sole and its support surface.
    pub clearance_m: f32,
    /// Maximum terrain height difference accepted relative to the authored sole.
    pub max_step_m: f32,
    /// Extra extent of a support probe beyond the permitted terrain height difference.
    pub probe_margin_m: f32,
    /// Steepest surface normal accepted as a foot support, measured from vertical.
    pub max_slope_degrees: f32,
    /// Maximum speed at which an unsupported terrain translation returns to the source pose.
    pub recovery_speed_mps: f32,
    /// Maximum number of pure candidate iterations per terrain solve.
    pub solver_iterations: u32,
    /// Permitted remaining sole-to-requested-clearance error after a candidate solve.
    pub residual_tolerance_m: f32,
}

impl Default for TerrainConfig {
    fn default() -> Self {
        Self {
            clearance_m: 0.001,
            max_step_m: 0.35,
            probe_margin_m: 0.10,
            max_slope_degrees: 45.0,
            recovery_speed_mps: 0.5,
            solver_iterations: 12,
            residual_tolerance_m: 0.0001,
        }
    }
}

impl TerrainConfig {
    /// Reject unbounded queries, invalid recovery and residuals that consume the clearance.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value, minimum, maximum) in [
            ("clearance_m", self.clearance_m, 0.0001, 0.01),
            ("max_step_m", self.max_step_m, 0.01, 0.5),
            ("probe_margin_m", self.probe_margin_m, 0.01, 0.5),
            ("max_slope_degrees", self.max_slope_degrees, 1.0, 60.0),
            ("recovery_speed_mps", self.recovery_speed_mps, 0.05, 3.0),
            (
                "residual_tolerance_m",
                self.residual_tolerance_m,
                0.00001,
                0.001,
            ),
        ] {
            if !value.is_finite() || !(minimum..=maximum).contains(&value) {
                return Err(format!("Неверный параметр terrain.{name}"));
            }
        }
        if !(1..=32).contains(&self.solver_iterations) {
            return Err("Число итераций terrain должно быть от 1 до 32".into());
        }
        if self.residual_tolerance_m > self.clearance_m * 0.5 {
            return Err("Допуск terrain превышает половину запаса над поверхностью".into());
        }
        Ok(())
    }
}
