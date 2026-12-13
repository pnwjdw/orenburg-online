//! Pure per-wheel force equations for later fixed-step rigid-body integration.
//!
//! All values use SI units and `f64`. In the orthonormal contact frame +X points
//! right, +Y is the surface normal and forward is -Z. Forces are applied to the
//! chassis at the real contact point by the Avian adapter. Ray casts, chassis
//! integration, gearing and road tests belong to that adapter. The wheel step
//! uses these contact forces to integrate angular speed and braking torque.

pub mod brakes;
pub mod traction;
pub mod wheel;

/// Invalid data or an unrepresentable calculation, never a NaN force to integrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PhysicsError {
    /// A length, coefficient, load or clock is outside its stated physical domain.
    #[error("Некорректные входные данные колеса или подвески")]
    InvalidInput,
    /// Finite inputs overflowed an intermediate force, torque or impulse.
    #[error("Расчёт силы колеса превысил числовой диапазон")]
    Overflow,
}

/// A positive finite simulation interval; independent of rendering frame time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedStep(f64);

impl FixedStep {
    /// Validate a physics interval. Choosing/stabilizing the integrator is the caller's job.
    pub fn new(seconds: f64) -> Result<Self, PhysicsError> {
        if positive(seconds) {
            Ok(Self(seconds))
        } else {
            Err(PhysicsError::InvalidInput)
        }
    }

    /// Exact accepted interval in seconds; never silently clamped or substituted.
    pub fn seconds(self) -> f64 {
        self.0
    }
}

fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}
fn nonnegative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}
fn finite(value: f64) -> Result<f64, PhysicsError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(PhysicsError::Overflow)
    }
}

/// Ray-suspension geometry and independent compression/rebound damping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParameters {
    /// Spring length at the bump stop, excluding the tire radius; nonnegative.
    pub minimum_length_m: f64,
    /// Zero-load spring length, strictly above the bump stop.
    pub rest_length_m: f64,
    /// Maximum reachable ray length at droop, at least the rest length.
    pub maximum_length_m: f64,
    /// Linear spring coefficient in N/m, positive.
    pub stiffness_n_per_m: f64,
    /// Compression damper coefficient in N*s/m, nonnegative.
    pub compression_damping_ns_per_m: f64,
    /// Rebound damper coefficient in N*s/m, nonnegative.
    pub rebound_damping_ns_per_m: f64,
}

impl SpringParameters {
    /// Validate coefficients and travel ordering without guessing missing geometry.
    pub fn validate(self) -> Result<(), PhysicsError> {
        if !nonnegative(self.minimum_length_m)
            || !positive(self.rest_length_m)
            || !positive(self.maximum_length_m)
            || self.minimum_length_m >= self.rest_length_m
            || self.rest_length_m > self.maximum_length_m
            || !positive(self.stiffness_n_per_m)
            || !nonnegative(self.compression_damping_ns_per_m)
            || !nonnegative(self.rebound_damping_ns_per_m)
        {
            return Err(PhysicsError::InvalidInput);
        }
        Ok(())
    }
}

/// One real ray-contact sample. The adapter supplies length and relative shaft speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringContact {
    /// Current spring length excluding tire radius, measured along the suspension axis.
    pub length_m: f64,
    /// Time derivative of length: negative compresses, positive extends.
    /// Includes both chassis and contacted-surface motion; not render interpolation.
    pub extension_speed_mps: f64,
}

/// Spring/damper components and unilateral support load in the suspension direction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpringForce {
    /// Compression limited by the actual configured bump stop, in metres.
    pub compression_m: f64,
    /// Nonnegative spring contribution k*x, in newtons.
    pub spring_n: f64,
    /// Signed damping contribution -c*length_rate, in newtons.
    pub damper_n: f64,
    /// max(spring + damper, 0): a ray contact cannot pull the road towards the car.
    /// Project onto the surface normal before supplying a tire's normal load.
    pub support_n: f64,
    /// The sampled length is below the bump stop; a chassis/travel constraint is still needed.
    pub bottomed_out: bool,
    /// A hit lies beyond maximum extension and therefore supplies no support.
    pub beyond_reach: bool,
}

impl SpringForce {
    /// Support impulse in N*s for the same fixed simulation step.
    pub fn impulse(self, step: FixedStep) -> Result<f64, PhysicsError> {
        if !nonnegative(self.support_n) {
            return Err(PhysicsError::InvalidInput);
        }
        finite(self.support_n * step.seconds())
    }
}

/// Evaluate a unilateral spring and damper. None means no ray contact and exactly zero load.
/// No persistent state is advanced here, so multiple queries cannot consume the timestep.
pub fn spring_force(
    parameters: SpringParameters,
    contact: Option<SpringContact>,
) -> Result<SpringForce, PhysicsError> {
    parameters.validate()?;
    let Some(contact) = contact else {
        return Ok(SpringForce::default());
    };
    if !nonnegative(contact.length_m) || !contact.extension_speed_mps.is_finite() {
        return Err(PhysicsError::InvalidInput);
    }
    if contact.length_m > parameters.maximum_length_m {
        return Ok(SpringForce {
            beyond_reach: true,
            ..SpringForce::default()
        });
    }
    let compression_m =
        (parameters.rest_length_m - contact.length_m.max(parameters.minimum_length_m)).max(0.0);
    let spring_n = finite(parameters.stiffness_n_per_m * compression_m)?;
    let damping = if contact.extension_speed_mps < 0.0 {
        parameters.compression_damping_ns_per_m
    } else {
        parameters.rebound_damping_ns_per_m
    };
    let damper_n = finite(-damping * contact.extension_speed_mps)?;
    let support_n = finite(spring_n + damper_n)?.max(0.0);
    Ok(SpringForce {
        compression_m,
        spring_n,
        damper_n,
        support_n,
        bottomed_out: contact.length_m < parameters.minimum_length_m,
        beyond_reach: false,
    })
}

/// Explicit per-contact road coefficients; dry/wet/ice selection belongs to surface data.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoadFriction {
    /// Maximum longitudinal force divided by normal load; zero permits free sliding.
    pub longitudinal: f64,
    /// Maximum lateral force divided by normal load; zero permits free sliding.
    pub lateral: f64,
}

/// Linear tire demand before the combined friction ellipse is applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TireParameters {
    /// Unloaded rolling radius, in metres, positive.
    pub radius_m: f64,
    /// Longitudinal force demand in N per unit slip ratio, positive.
    pub longitudinal_stiffness_n: f64,
    /// Lateral force demand in N/radian, positive.
    pub cornering_stiffness_n_per_rad: f64,
    /// Positive explicit regularization speed near rest, in m/s.
    /// It prevents division by zero; it is not a speed or force cap.
    pub reference_speed_mps: f64,
}

impl TireParameters {
    /// Validate the constitutive model's finite positive parameters.
    pub fn validate(self) -> Result<(), PhysicsError> {
        if [
            self.radius_m,
            self.longitudinal_stiffness_n,
            self.cornering_stiffness_n_per_rad,
            self.reference_speed_mps,
        ]
        .into_iter()
        .all(positive)
        {
            Ok(())
        } else {
            Err(PhysicsError::InvalidInput)
        }
    }
}

/// Contact kinematics sampled from one physics step, relative to the moving road.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TireContact {
    /// Chassis contact-point speed along forward (-Z), positive when moving forward.
    pub forward_speed_mps: f64,
    /// Contact-point lateral speed along +X; positive slides right.
    pub right_speed_mps: f64,
    /// Signed angular speed: positive means the rotation that rolls forward.
    /// Its scalar convention is not the contact-frame +X angular-vector direction.
    pub wheel_speed_rad_s: f64,
    /// Actual nonnegative load along the road normal, in newtons.
    pub normal_load_n: f64,
    /// Actual selected road coefficients for this contact.
    pub friction: RoadFriction,
}

/// Finite tire forces acting on the chassis; no arbitrary numerical force ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TireForce {
    /// Orthonormal contact-frame vector [right, normal, back], in newtons; Y is zero.
    pub local_newtons: [f64; 3],
    /// (rim - forward speed) / max(|rim|, |forward speed|, reference speed).
    pub longitudinal_slip: f64,
    /// atan2(right speed, max(|forward speed|, reference speed)), in radians.
    pub lateral_slip_radians: f64,
    /// Torque on the rotating wheel, opposing positive forward traction, in N*m.
    pub reaction_torque_nm: f64,
}

impl TireForce {
    /// Convert the force to a fixed-step impulse without changing its physical limit.
    pub fn impulse(self, step: FixedStep) -> Result<[f64; 3], PhysicsError> {
        let [x, y, z] = self.local_newtons;
        if ![x, y, z].into_iter().all(f64::is_finite) {
            return Err(PhysicsError::InvalidInput);
        }
        Ok([
            finite(x * step.seconds())?,
            finite(y * step.seconds())?,
            finite(z * step.seconds())?,
        ])
    }
}

/// Linear slip demand followed by radial projection onto the load-scaled friction ellipse.
/// Using absolute rolling speed for lateral slip keeps reverse handling resistive.
/// None/no load produce no forces; wheel spin alone never creates airborne traction.
pub fn tire_force(
    parameters: TireParameters,
    contact: Option<TireContact>,
) -> Result<TireForce, PhysicsError> {
    parameters.validate()?;
    let Some(contact) = contact else {
        return Ok(TireForce::default());
    };
    if ![
        contact.forward_speed_mps,
        contact.right_speed_mps,
        contact.wheel_speed_rad_s,
    ]
    .into_iter()
    .all(f64::is_finite)
        || !nonnegative(contact.normal_load_n)
        || !nonnegative(contact.friction.longitudinal)
        || !nonnegative(contact.friction.lateral)
    {
        return Err(PhysicsError::InvalidInput);
    }
    let rim_speed = finite(contact.wheel_speed_rad_s * parameters.radius_m)?;
    let denominator = rim_speed
        .abs()
        .max(contact.forward_speed_mps.abs())
        .max(parameters.reference_speed_mps);
    // Normalize each velocity before subtracting, so opposite finite extreme speeds cannot overflow.
    let longitudinal_slip = rim_speed / denominator - contact.forward_speed_mps / denominator;
    let lateral_slip_radians = contact.right_speed_mps.atan2(
        contact
            .forward_speed_mps
            .abs()
            .max(parameters.reference_speed_mps),
    );
    let longitudinal_limit = finite(contact.friction.longitudinal * contact.normal_load_n)?;
    let lateral_limit = finite(contact.friction.lateral * contact.normal_load_n)?;
    let mut longitudinal = if longitudinal_limit > 0.0 {
        finite(parameters.longitudinal_stiffness_n * longitudinal_slip)?
    } else {
        0.0
    };
    let mut lateral = if lateral_limit > 0.0 {
        finite(-parameters.cornering_stiffness_n_per_rad * lateral_slip_radians)?
    } else {
        0.0
    };
    let x = if longitudinal_limit > 0.0 {
        finite(longitudinal / longitudinal_limit)?
    } else {
        0.0
    };
    let y = if lateral_limit > 0.0 {
        finite(lateral / lateral_limit)?
    } else {
        0.0
    };
    let demand = finite(x.hypot(y))?;
    if demand > 1.0 {
        longitudinal /= demand;
        lateral /= demand;
    }
    Ok(TireForce {
        local_newtons: [lateral, 0.0, -longitudinal],
        longitudinal_slip,
        lateral_slip_radians,
        reaction_torque_nm: finite(-longitudinal * parameters.radius_m)?,
    })
}
