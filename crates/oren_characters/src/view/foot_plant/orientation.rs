//! Contact-only rotation correction relative to the freshly authored pose.

use bevy::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct ContactRotation {
    pub source: Quat,
    pub anchor: Quat,
    pub weight: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RotationRequest {
    pub desired_local: Quat,
    pub mass: f32,
}

impl RotationRequest {
    /// Prepare an external terrain target without consuming temporal state.
    /// Inputs are already unit quaternions in the owner's basis; preserve them
    /// exactly when the requested target is inside the contact-mass envelope.
    pub(super) fn bounded(desired_local: Quat, raw_local: Quat, mass: f32) -> Option<Self> {
        if !is_unit(desired_local) || !is_unit(raw_local) || !valid_mass(mass) {
            return None;
        }
        let radius = std::f32::consts::PI * mass;
        let desired_local = if angle(raw_local, desired_local) <= radius {
            desired_local
        } else {
            approach(raw_local, desired_local, radius)
        };
        Some(Self {
            desired_local,
            mass,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct OrientationState {
    // The visible correction is diagnostic state, bounded by PI * contact mass.
    correction_local: Vec3,
    previous_visible_local: Option<Quat>,
    previous_raw_local: Option<Quat>,
    previous_raw_world: Option<Quat>,
    previous_visible_world: Option<Quat>,
    previous_mass: f32,
}

fn unit(rotation: Quat) -> Option<Quat> {
    (rotation.is_finite() && rotation.length_squared() > 1.0e-12).then(|| rotation.normalize())
}

fn is_unit(rotation: Quat) -> bool {
    rotation.is_finite() && (rotation.length_squared() - 1.0).abs() <= 1.0e-5
}

fn valid_mass(mass: f32) -> bool {
    mass.is_finite() && mass > 0.0 && mass <= 1.0
}

fn rotation_vector(mut rotation: Quat) -> Vec3 {
    // q and -q describe the same correction. At exactly PI the axis choice is
    // made in the owner's basis, so a world turn cannot change that choice.
    let negative_axis = [rotation.x, rotation.y, rotation.z]
        .into_iter()
        .find(|value| *value != 0.0)
        .is_some_and(|value| value < 0.0);
    if rotation.w < 0.0 || (rotation.w == 0.0 && negative_axis) {
        rotation = -rotation;
    }
    let vector = Vec3::new(rotation.x, rotation.y, rotation.z);
    let sine = vector.length();
    if sine <= 1.0e-7 {
        vector * 2.0
    } else {
        vector * (2.0 * sine.atan2(rotation.w) / sine)
    }
}

fn angle(from: Quat, to: Quat) -> f32 {
    let delta = (to * from.inverse()).normalize();
    2.0 * Vec3::new(delta.x, delta.y, delta.z)
        .length()
        .atan2(delta.w.abs())
}

fn approach(from: Quat, to: Quat, distance: f32) -> Quat {
    let delta = rotation_vector((to * from.inverse()).normalize());
    let length = delta.length();
    if length <= distance {
        to
    } else if distance <= 0.0 {
        from
    } else {
        (Quat::from_scaled_axis(delta * (distance / length)) * from).normalize()
    }
}

fn bounded_step(previous: Quat, desired: Quat, raw: Quat, radius: f32, budget: f32) -> Quat {
    // Moving the envelope's center and shrinking its radius require at most
    // the authored angular step plus PI * released mass of forced motion.
    let forced = (angle(previous, raw) - radius).max(0.0);
    let inside = approach(previous, raw, forced);
    let remaining = (budget - forced).max(0.0);
    let direct = approach(inside, desired, remaining);
    if angle(direct, raw) <= radius {
        direct
    } else {
        // SO(3) balls above PI/2 need not be geodesically convex. A path
        // through their center stays inside and uses the same arc budget.
        let to_raw = angle(inside, raw);
        if remaining <= to_raw {
            approach(inside, raw, remaining)
        } else {
            approach(raw, desired, remaining - to_raw)
        }
    }
}

/// Source-contact target before any terrain normal alignment or temporal limit.
pub(super) fn request(
    raw: Quat,
    owner: Quat,
    contacts: &[ContactRotation],
) -> Option<RotationRequest> {
    let raw = unit(raw).unwrap_or(Quat::IDENTITY);
    let owner = unit(owner)?;
    request_prepared(raw, owner, contacts).map(|(request, _)| request)
}

fn request_prepared(
    raw: Quat,
    owner: Quat,
    contacts: &[ContactRotation],
) -> Option<(RotationRequest, Quat)> {
    let mut total = 0.0_f64;
    let mut weighted = [0.0_f64; 3];
    for contact in contacts {
        if !contact.weight.is_finite() || contact.weight <= 0.0 {
            continue;
        }
        let (Some(source), Some(anchor)) = (unit(contact.source), unit(contact.anchor)) else {
            continue;
        };
        let correction = (owner.inverse() * anchor * source.inverse() * owner).normalize();
        let vector = rotation_vector(correction);
        let weight = f64::from(contact.weight);
        total += weight;
        for (sum, value) in weighted.iter_mut().zip(vector.to_array()) {
            *sum += weight * f64::from(value);
        }
    }
    if total <= 0.0 || !total.is_finite() {
        return None;
    }
    let mass = total.min(1.0) as f32;
    let target = Vec3::from_array(weighted.map(|value| (value / total) as f32));
    let raw_local = (owner.inverse() * raw).normalize();
    let desired_local = (Quat::from_scaled_axis(target * mass) * raw_local).normalize();
    Some((
        RotationRequest {
            desired_local,
            mass,
        },
        raw_local,
    ))
}

impl OrientationState {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn update(
        &mut self,
        raw: Quat,
        owner: Quat,
        contacts: &[ContactRotation],
        dt: f32,
        max_speed: f32,
    ) -> Quat {
        let raw = unit(raw).unwrap_or(Quat::IDENTITY);
        let Some(owner) = unit(owner) else {
            self.clear();
            return raw;
        };
        if !dt.is_finite() || dt < 0.0 || !max_speed.is_finite() || max_speed <= 0.0 {
            self.clear();
            return raw;
        }
        let Some((request, raw_local)) = request_prepared(raw, owner, contacts) else {
            self.clear();
            return raw;
        };
        self.finish_prepared(raw, owner, raw_local, request, dt, max_speed)
    }

    /// Evaluate an already prepared target on this state. Trial callers copy the
    /// pre-frame state and commit only the chosen copy after their pure solves.
    pub(super) fn update_requested(
        &mut self,
        raw: Quat,
        owner: Quat,
        request: Option<RotationRequest>,
        dt: f32,
        max_speed: f32,
    ) -> Quat {
        let raw = unit(raw).unwrap_or(Quat::IDENTITY);
        let Some(owner) = unit(owner) else {
            self.clear();
            return raw;
        };
        let Some(request) = request else {
            self.clear();
            return raw;
        };
        if !dt.is_finite()
            || dt < 0.0
            || !max_speed.is_finite()
            || max_speed <= 0.0
            || !is_unit(request.desired_local)
            || !valid_mass(request.mass)
        {
            self.clear();
            return raw;
        }
        let raw_local = (owner.inverse() * raw).normalize();
        if angle(raw_local, request.desired_local) > std::f32::consts::PI * request.mass + 1.0e-5 {
            self.clear();
            return raw;
        }
        self.finish_prepared(raw, owner, raw_local, request, dt, max_speed)
    }

    fn finish_prepared(
        &mut self,
        raw: Quat,
        owner: Quat,
        raw_local: Quat,
        request: RotationRequest,
        dt: f32,
        max_speed: f32,
    ) -> Quat {
        let desired = request.desired_local;
        let mass = request.mass;
        let desired_world = (owner * desired).normalize();
        let radius = std::f32::consts::PI * mass;
        let procedural_step = max_speed * dt.clamp(0.0, 0.1);
        let release_step = std::f32::consts::PI * (self.previous_mass - mass).max(0.0);

        // Changing the owner's basis cannot move an already held, stationary
        // world target. This only recognizes a continuous full-contact hold;
        // neither acquisition nor a new target can bypass the motion budget.
        const STATIONARY_WORLD_EPSILON: f32 = 1.0e-6;
        let stationary_hold = mass == 1.0
            && self.previous_mass == 1.0
            && self
                .previous_visible_world
                .is_some_and(|previous| angle(previous, desired_world) <= STATIONARY_WORLD_EPSILON);
        let visible = if stationary_hold {
            desired
        } else {
            let previous = self.previous_visible_local.unwrap_or(raw_local);
            let previous_raw = self.previous_raw_local.unwrap_or(raw_local);
            let authored_step = angle(previous_raw, raw_local);
            let budget = authored_step + procedural_step + release_step;
            bounded_step(previous, desired, raw_local, radius, budget)
        };
        let mut output = (owner * visible).normalize();
        if let (Some(previous), Some(previous_raw)) =
            (self.previous_visible_world, self.previous_raw_world)
        {
            // Owner and authored rotations can counter-rotate. Their separate
            // local steps must not enlarge the actual world-space allowance.
            let budget = angle(previous_raw, raw) + procedural_step + release_step;
            if angle(previous, output) > budget {
                output = bounded_step(previous, output, raw, radius, budget);
            }
        }
        let visible = (owner.inverse() * output).normalize();
        self.correction_local = rotation_vector((visible * raw_local.inverse()).normalize());
        self.previous_visible_local = Some(visible);
        self.previous_raw_local = Some(raw_local);
        self.previous_raw_world = Some(raw);
        self.previous_visible_world = Some(output);
        self.previous_mass = mass;
        output
    }
}
