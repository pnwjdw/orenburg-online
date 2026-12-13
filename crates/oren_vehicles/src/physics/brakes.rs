//! Mechanical service-brake proportioning, before the independent ABS valves.

use super::{PhysicsError, finite, nonnegative};

/// Master-cylinder pressure at which the spring-loaded proportioning valve opens.
/// Ordinary service braking keeps the calibrated axle split, including in turns.
/// The remaining 15% of pedal travel progressively engages the load linkage.
const PRESSURE_KNEE: f32 = 0.85;

fn valve_opening(pedal: f32) -> Result<f32, PhysicsError> {
    if !(0.0..=1.0).contains(&pedal) {
        return Err(PhysicsError::InvalidInput);
    }
    Ok((pedal - PRESSURE_KNEE).max(0.0) / (1.0 - PRESSURE_KNEE))
}

/// Apply the pedal's pressure curve before distributing the braking effort.
pub fn service_front_fraction(
    bias: f32,
    pedal: f32,
    normal_load_n: [f64; 8],
) -> Result<f32, PhysicsError> {
    front_fraction(bias, valve_opening(pedal)?, normal_load_n)
}

/// Share of a tandem group's service force for its outer axle. The companion
/// nearer the middle of the chassis carries the remainder. Under pitch the
/// inner and outer springs compress differently even on a flat road.
pub fn tandem_outer_fraction(
    pedal: f32,
    outer_load_n: [f64; 2],
    inner_load_n: [f64; 2],
) -> Result<f64, PhysicsError> {
    let opening = f64::from(valve_opening(pedal)?);
    if !outer_load_n
        .into_iter()
        .chain(inner_load_n)
        .all(nonnegative)
    {
        return Err(PhysicsError::InvalidInput);
    }
    let outer = outer_load_n[0] + outer_load_n[1];
    let total = finite(outer + inner_load_n[0] + inner_load_n[1])?;
    if total == 0.0 {
        return Ok(0.5);
    }
    Ok(0.5 + opening * (outer / total - 0.5))
}

/// Front hydraulic pressure fraction for a load-sensing balance valve.
///
/// The axle groups are FL/FR, RL/RR, optional rear tandem and optional front
/// tandem. Suspension reactions include payload and pitch in either direction.
/// The linkage changes axle balance only: left/right pressures remain equal.
/// It has no knowledge of road friction, wheel slip or stopping distance.
fn front_fraction(bias: f32, opening: f32, normal_load_n: [f64; 8]) -> Result<f32, PhysicsError> {
    if !(0.0..=1.0).contains(&bias)
        || !(0.0..=1.0).contains(&opening)
        || !normal_load_n.into_iter().all(nonnegative)
    {
        return Err(PhysicsError::InvalidInput);
    }
    let [fl, fr, rl, rr, ml, mr, fml, fmr] = normal_load_n;
    let front = fl + fr + fml + fmr;
    let rear = rl + rr + ml + mr;
    let total = finite(front + rear)?;
    if total == 0.0 || opening == 0.0 || bias == 0.0 || bias == 1.0 {
        return Ok(bias);
    }
    let nominal = f64::from(bias);
    // At equal circuit leverage each circuit can give up half the remaining
    // pressure stroke. Scale this finite travel by the front/rear leverage.
    // This leaves the mechanical bias effective even at full pressure.
    let travel = 0.5 * f64::from(1.0 - PRESSURE_KNEE) * nominal / (1.0 - nominal);
    let correction = (front / total - nominal).clamp(-travel, travel);
    Ok((nominal + f64::from(opening) * correction) as f32)
}
