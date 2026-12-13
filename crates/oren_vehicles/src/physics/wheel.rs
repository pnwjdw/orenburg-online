//! One-wheel backward-Euler angular step, with road velocity held at the sampled
//! fixed-step value. Positive omega rolls towards contact-frame forward (-Z).
//! The chassis adapter must apply the RETURNED tire force at the contact point;
//! it must not evaluate a second force at the old omega or snap omega to v/r.
//!
//! This is an implicit wheel solve, not an implicit coupled chassis solver.
//! Friction, road velocity and wheel inertia are caller data; there is no speed
//! ceiling, wear law, measured performance claim or hidden rolling resistance.

use super::{
    FixedStep, PhysicsError, TireContact, TireForce, TireParameters, finite, nonnegative, positive,
    tire_force,
};

// 80 bounded bisections exceed the 53-bit f64 significand. A sign bracket is
// sufficient: normalized slip is NOT globally monotone for counter-rotation.
const MAX_ITERATIONS: u8 = 80;
// Rounding allowance for the short velocity-balance expression, scaled by its
// actual operands rather than an arbitrary force/speed acceptance threshold.
const ROUNDING_ULPS: f64 = 64.0;

/// Constitutive data for one rotating wheel, independent of vehicle mass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelParameters {
    /// Wheel/rotor inertia about the axle, in kg*m²; finite and positive.
    pub inertia_kg_m2: f64,
    /// Existing load/friction/slip model, evaluated at the solved angular speed.
    pub tire: TireParameters,
}

/// External axle moments held constant over this fixed step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WheelTorques {
    /// Signed drive moment in N*m; positive drives forward, negative reverse.
    pub drive_nm: f64,
    /// Nonnegative brake capacity in N*m. The actual brake opposes final motion,
    /// or supplies only the balancing moment required to stay stopped.
    pub brake_capacity_nm: f64,
}

/// Invalid physical inputs, arithmetic overflow or an unresolved finite balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WheelError {
    /// Existing force model validation/arithmetic failure.
    #[error(transparent)]
    Physics(#[from] PhysicsError),
    /// No sufficiently accurate root after the bounded solve; no state is accepted.
    #[error("Не удалось разрешить баланс моментов колеса")]
    UnresolvedBalance,
}

/// Accepted fixed-step result. It is the caller's responsibility to commit once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelStep {
    /// Solved signed angular speed in radians/second, never replaced by road v/r.
    pub angular_speed_rad_s: f64,
    /// Actual force and reaction torque evaluated at that same final omega.
    pub tire: TireForce,
    /// Signed applied brake torque, whose magnitude is at most the capacity.
    pub brake_torque_nm: f64,
    /// Signed remaining torque-balance error in N*m, for integration diagnostics.
    pub balance_residual_nm: f64,
    /// Number of bisection evaluations; zero for static/free-wheel closed forms.
    pub iterations: u8,
}

struct Balance {
    parameters: WheelParameters,
    contact: Option<TireContact>,
    previous: f64,
    drive: f64,
    h_over_inertia: f64,
}

impl Balance {
    fn force(&self, omega: f64) -> Result<TireForce, WheelError> {
        Ok(tire_force(
            self.parameters.tire,
            self.contact.map(|contact| TireContact {
                wheel_speed_rad_s: omega,
                ..contact
            }),
        )?)
    }

    fn residual(&self, omega: f64, brake: f64, force: TireForce) -> Result<(f64, f64), WheelError> {
        let drive = finite(self.h_over_inertia * self.drive)?;
        let reaction = finite(self.h_over_inertia * force.reaction_torque_nm)?;
        let brake = finite(self.h_over_inertia * brake)?;
        let residual =
            finite(finite(finite(finite(omega - self.previous)? - drive)? - reaction)? - brake)?;
        let scale =
            finite(omega.abs() + self.previous.abs() + drive.abs() + reaction.abs() + brake.abs())?;
        let tolerance = ROUNDING_ULPS * f64::EPSILON * scale.max(f64::MIN_POSITIVE);
        Ok((residual, tolerance))
    }

    fn finish(
        &self,
        omega: f64,
        brake: f64,
        iterations: u8,
        adjacent_subnormal: bool,
    ) -> Result<WheelStep, WheelError> {
        let force = self.force(omega)?;
        let (residual, tolerance) = self.residual(omega, brake, force)?;
        if residual.abs() > tolerance && !(adjacent_subnormal && residual.abs() < f64::MIN_POSITIVE)
        {
            return Err(WheelError::UnresolvedBalance);
        }
        Ok(WheelStep {
            angular_speed_rad_s: omega,
            tire: force,
            brake_torque_nm: brake,
            balance_residual_nm: finite(residual / self.h_over_inertia)?,
            iterations,
        })
    }
}

/// Solve I*(omega1-omega0)/dt = drive + tire_reaction(omega1) + brake.
///
/// `contact.wheel_speed_rad_s` must equal `previous_speed_rad_s`: rejecting an
/// inconsistent sample prevents silently mixing two state histories. Only the
/// candidate omega is replaced during the solve; all road data remain unchanged.
/// None means free flight: inertia/drive/brake still act, but tire force is zero.
///
/// At zero, brake is a static interval [-capacity,+capacity]. Outside that
/// interval its sign opposes omega1. Brakes alone therefore cannot reverse a
/// stationary-road wheel; sufficiently strong drive or a moving road may do so.
/// The finite friction torque bound supplies a signed bracket; bisection chooses
/// a deterministic root even in counter-rotation regions that are nonmonotone.
pub fn advance(
    parameters: WheelParameters,
    previous_speed_rad_s: f64,
    torques: WheelTorques,
    contact: Option<TireContact>,
    step: FixedStep,
) -> Result<WheelStep, WheelError> {
    parameters.tire.validate()?;
    if !positive(parameters.inertia_kg_m2)
        || !previous_speed_rad_s.is_finite()
        || !torques.drive_nm.is_finite()
        || !nonnegative(torques.brake_capacity_nm)
        || contact.is_some_and(|contact| contact.wheel_speed_rad_s != previous_speed_rad_s)
    {
        return Err(PhysicsError::InvalidInput.into());
    }
    // Validate the whole actual sample even when a brake could hold the wheel.
    tire_force(parameters.tire, contact)?;
    let h_over_inertia = finite(step.seconds() / parameters.inertia_kg_m2)?;
    if h_over_inertia == 0.0 {
        return Err(PhysicsError::Overflow.into());
    }
    let balance = Balance {
        parameters,
        contact,
        previous: previous_speed_rad_s,
        drive: torques.drive_nm,
        h_over_inertia,
    };
    let free = finite(previous_speed_rad_s + finite(h_over_inertia * torques.drive_nm)?)?;
    let brake_delta = finite(h_over_inertia * torques.brake_capacity_nm)?;
    let at_zero = balance.force(0.0)?;
    let zero_demand = finite(free + finite(h_over_inertia * at_zero.reaction_torque_nm)?)?;
    if zero_demand.abs() <= brake_delta {
        let brake = finite(-zero_demand / h_over_inertia)?
            .clamp(-torques.brake_capacity_nm, torques.brake_capacity_nm);
        return balance.finish(0.0, brake, 0, false);
    }
    let sign = zero_demand.signum();
    let brake = -sign * torques.brake_capacity_nm;
    let maximum_reaction = if let Some(contact) = contact {
        finite(
            finite(contact.friction.longitudinal * contact.normal_load_n)?
                * parameters.tire.radius_m,
        )?
    } else {
        0.0
    };
    if maximum_reaction == 0.0 {
        return balance.finish(
            finite(free + finite(h_over_inertia * brake)?)?,
            brake,
            0,
            false,
        );
    }
    let mut low = 0.0;
    let mut high = finite(free.abs() + brake_delta + finite(h_over_inertia * maximum_reaction)?)?;
    // Tire reaction always points towards rolling speed, even where its
    // magnitude is nonmonotone. A root lies between the torque-only speed and
    // v/r. Intersecting that interval with the force bound keeps near-zero
    // solves well scaled; v/r is a BRACKET endpoint, never an imposed result.
    let torque_only = finite(free + finite(h_over_inertia * brake)?)?;
    if let Some(contact) = contact {
        let rolling = contact.forward_speed_mps / parameters.tire.radius_m;
        if rolling.is_finite() {
            high = high.min((sign * torque_only).max(sign * rolling).max(0.0));
        }
    }
    let force = balance.force(sign * high)?;
    let (edge, tolerance) = balance.residual(sign * high, brake, force)?;
    if edge.abs() <= tolerance {
        return balance.finish(sign * high, brake, 0, false);
    }
    if edge * sign < 0.0 {
        return Err(WheelError::UnresolvedBalance);
    }
    let mut best = high;
    let mut smallest = edge.abs();
    let mut iterations = 0;
    for iteration in 1..=MAX_ITERATIONS {
        let middle = low + (high - low) * 0.5;
        if middle == low || middle == high {
            // At gradual underflow the nearest two representable speeds can
            // straddle the physical zero with no float within the ordinary
            // residual budget. Verify that bracket before rounding to the
            // endpoint whose actual evaluated balance is closer to zero.
            if high <= f64::MIN_POSITIVE {
                let left = balance
                    .residual(sign * low, brake, balance.force(sign * low)?)?
                    .0
                    * sign;
                let right = balance
                    .residual(sign * high, brake, balance.force(sign * high)?)?
                    .0
                    * sign;
                if left <= 0.0 && right >= 0.0 {
                    let endpoint = if -left < right { low } else { high };
                    return balance.finish(sign * endpoint, brake, iterations, true);
                }
            }
            break;
        }
        iterations = iteration;
        let force = balance.force(sign * middle)?;
        let (residual, tolerance) = balance.residual(sign * middle, brake, force)?;
        if residual.abs() < smallest {
            best = middle;
            smallest = residual.abs();
        }
        if residual.abs() <= tolerance {
            return balance.finish(sign * middle, brake, iterations, false);
        }
        if residual * sign < 0.0 {
            low = middle;
        } else {
            high = middle;
        }
    }
    balance.finish(sign * best, brake, iterations, false)
}
