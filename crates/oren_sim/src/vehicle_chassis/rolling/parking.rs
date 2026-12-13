//! Static contact patch for a parked car. A velocity-only tire law cannot
//! oppose a steady side load at rest: it would have to slide continuously.
//! Accumulate elastic tread deflection while the patch sticks, keeping the
//! native wheel's angular solution and the actual tire and brake limits.

use super::Entity;
use oren_vehicles::physics::{
    FixedStep, TireContact,
    wheel::{WheelParameters, WheelStep},
};

/// Relaxation length converting tread displacement to equivalent slip.
const PATCH_M: f64 = 0.16;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Tread {
    collider: Option<Entity>,
    right_m: f64,
    forward_m: f64,
}

impl Tread {
    pub(super) fn apply(
        &mut self,
        collider: Option<Entity>,
        contact: TireContact,
        wheel: WheelParameters,
        brake_capacity_nm: f64,
        step: FixedStep,
        result: &mut WheelStep,
    ) {
        let speed = contact.right_speed_mps.hypot(contact.forward_speed_mps);
        // Outside the adhesion region the native sliding solution is complete.
        // Fade strain before it leaves the patch, including after an impact.
        let adhesion = ((0.18 - speed) / 0.10).clamp(0.0, 1.0);
        if contact.normal_load_n <= 0.0 || collider.is_none() || adhesion == 0.0 {
            *self = Self::default();
            return;
        }
        if self.collider != collider {
            *self = Self {
                collider,
                ..Self::default()
            };
        }
        let tire = &mut result.tire;
        let [side, _, back] = tire.local_newtons;
        let max_back = contact.normal_load_n * contact.friction.longitudinal;
        let max_side = contact.normal_load_n * contact.friction.lateral;
        let dt = step.seconds();
        let radius = wheel.tire.radius_m;

        // Only a wheel already held at zero omega can exchange a static
        // reaction with the brake. A free wheel rolls normally down a grade.
        if result.angular_speed_rad_s == 0.0 && brake_capacity_nm > 0.0 && max_back > 0.0 {
            let stiffness = wheel.tire.longitudinal_stiffness_n / PATCH_M;
            let strain = (self.forward_m + contact.forward_speed_mps * dt) * adhesion;
            let requested = (back + strain * stiffness).clamp(-max_back, max_back);
            let old_brake = result.brake_torque_nm;
            let old_reaction = tire.reaction_torque_nm;
            let brake = (old_brake + old_reaction - requested * radius)
                .clamp(-brake_capacity_nm, brake_capacity_nm);
            // Equal and opposite changes preserve I * delta(omega) / dt.
            let reaction = old_reaction + (old_brake - brake);
            tire.local_newtons[2] = reaction / radius;
            tire.reaction_torque_nm = reaction;
            result.brake_torque_nm = brake;
            result.balance_residual_nm =
                -wheel.inertia_kg_m2 * contact.wheel_speed_rad_s / dt - reaction - brake;
            self.forward_m = (tire.local_newtons[2] - back) / stiffness;
        } else {
            self.forward_m = 0.0;
        }

        // All supported tires can react to camber. Only store the elastic
        // part that fits in the remaining friction ellipse (no wind-up on ice).
        let used = if max_back > 0.0 {
            tire.local_newtons[2] / max_back
        } else {
            0.0
        };
        let remaining = max_side * (1.0 - used * used).max(0.0).sqrt();
        let stiffness = wheel.tire.cornering_stiffness_n_per_rad / PATCH_M;
        let strain = (self.right_m + contact.right_speed_mps * dt) * adhesion;
        let lateral = (side - strain * stiffness).clamp(-remaining, remaining);
        tire.local_newtons[0] = lateral;
        self.right_m = (side - lateral) / stiffness;
    }
}
