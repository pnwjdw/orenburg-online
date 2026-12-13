//! Directional gait weights and an independent, uninterrupted normalized step clock.

use super::{Definition, Role};
use bevy_math::Vec2;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    f32::consts::{FRAC_PI_4, PI, TAU},
};

/// Locomotion families sharing the same directional sectors and contact phase.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gait {
    /// Ordinary forward walking and its directional derivatives.
    Walk,
    /// Running without the sprint posture.
    Run,
    /// Sprinting with the authored longer stride.
    Sprint,
    /// Crouched walking in all directions.
    Crouch,
}

impl Gait {
    /// Every locomotion family in deterministic graph construction order.
    pub const ALL: [Self; 4] = [Self::Walk, Self::Run, Self::Sprint, Self::Crouch];

    /// The forward authored source role of this family.
    pub const fn role(self) -> Role {
        match self {
            Self::Walk => Role::Walk,
            Self::Run => Role::Run,
            Self::Sprint => Role::Sprint,
            Self::Crouch => Role::CrouchWalk,
        }
    }
}

/// Stable motion identity; graph nodes remain shared while weights are per character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MotionKey {
    /// A timed or quiet pose without a directional gait anchor.
    Stationary(Role),
    /// An eight-way gait anchor, with zero forward and positive sectors turning left.
    Directional {
        /// The gait controlling posture and calibrated stride length.
        gait: Gait,
        /// Forward, forward-left, left, back-left, back, back-right, right, forward-right.
        sector: u8,
    },
}

impl MotionKey {
    fn valid(self) -> bool {
        match self {
            Self::Stationary(role) => !role.moving(),
            Self::Directional { sector, .. } => sector < 8,
        }
    }
}

/// Sector heading around gameplay Y, wrapped into [-pi, pi).
pub fn sector_yaw(sector: u8) -> f32 {
    let angle = f32::from(sector % 8) * FRAC_PI_4;
    if angle >= PI { angle - TAU } else { angle }
}

/// Compute normalized pose targets from velocity in the body's local X/Z plane.
///
/// Adjacent sectors interpolate across the circular boundary. Gait transitions span
/// the configured width around each threshold; ordinary stand-to-walk spans idle to
/// twice the configured idle threshold. Airborne and crouched states take priority.
pub fn targets(
    definition: &Definition,
    grounded: bool,
    crouched: bool,
    local_velocity: Vec2,
) -> BTreeMap<MotionKey, f32> {
    if !grounded {
        return BTreeMap::from([(MotionKey::Stationary(Role::JumpLoop), 1.0)]);
    }
    let stationary = if crouched {
        Role::CrouchIdle
    } else {
        Role::Idle
    };
    let speed = local_velocity.length();
    if !local_velocity.is_finite() || !speed.is_finite() || speed <= definition.idle_speed_mps {
        return BTreeMap::from([(MotionKey::Stationary(stationary), 1.0)]);
    }

    let motion = ((speed - definition.idle_speed_mps) / definition.idle_speed_mps).clamp(0.0, 1.0);
    let mut result = BTreeMap::new();
    add(&mut result, MotionKey::Stationary(stationary), 1.0 - motion);

    let angle = (-local_velocity.x).atan2(-local_velocity.y).rem_euclid(TAU);
    let sector_position = angle / FRAC_PI_4;
    let lower = (sector_position.floor() as u8) % 8;
    let fraction = sector_position.fract();
    let directions = [(lower, 1.0 - fraction), ((lower + 1) % 8, fraction)];
    if crouched {
        for (sector, weight) in directions {
            add(
                &mut result,
                MotionKey::Directional {
                    gait: Gait::Crouch,
                    sector,
                },
                motion * weight,
            );
        }
    } else {
        let running = crossfade(
            speed,
            definition.run_start_mps,
            definition.gait_blend_width_mps,
        );
        let sprinting = crossfade(
            speed,
            definition.sprint_start_mps,
            definition.gait_blend_width_mps,
        );
        let gaits = [
            (Gait::Walk, 1.0 - running),
            (Gait::Run, running * (1.0 - sprinting)),
            (Gait::Sprint, running * sprinting),
        ];
        for (gait, gait_weight) in gaits {
            for (sector, direction_weight) in directions {
                add(
                    &mut result,
                    MotionKey::Directional { gait, sector },
                    motion * gait_weight * direction_weight,
                );
            }
        }
    }
    normalize(&mut result);
    result
}

fn crossfade(speed: f32, threshold: f32, width: f32) -> f32 {
    ((speed - threshold + width * 0.5) / width).clamp(0.0, 1.0)
}

fn add(weights: &mut BTreeMap<MotionKey, f32>, key: MotionKey, value: f32) {
    if value > 0.0 && value.is_finite() {
        *weights.entry(key).or_default() += value;
    }
}

fn normalize(weights: &mut BTreeMap<MotionKey, f32>) {
    weights.retain(|key, value| key.valid() && value.is_finite() && *value > 0.0);
    // Scaling before summing prevents finite but very large external weights overflowing.
    let maximum = weights.values().copied().fold(0.0_f32, f32::max);
    if maximum == 0.0 {
        return;
    }
    let sum: f32 = weights.values().map(|value| value / maximum).sum();
    for value in weights.values_mut() {
        *value = (*value / maximum) / sum;
    }
}

/// Per-character weights and a phase that survives movement, posture and skin changes.
#[derive(Clone, Debug, Default)]
pub struct PhaseController {
    /// Normalized shared cycle phase in [0, 1), independent of authored phase offsets.
    pub phase: f32,
    /// Current normalized weights, including still-fading interrupted motions.
    pub weights: BTreeMap<MotionKey, f32>,
}

impl PhaseController {
    /// Advance a bounded step and blend from the current pose towards fresh targets.
    ///
    /// The first valid target initializes an unloaded pose immediately. Subsequent
    /// calls never restart a transition from its original endpoint. Invalid target
    /// values are discarded; empty targets leave the current pose intact. Render
    /// stalls advance at most 0.1 seconds to avoid skipping whole contact intervals.
    pub fn update(
        &mut self,
        mut targets: BTreeMap<MotionKey, f32>,
        dt: f32,
        transition_seconds: f32,
        frequency: f32,
    ) {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let frequency = if frequency.is_finite() {
            frequency.max(0.0)
        } else {
            0.0
        };
        let phase = if self.phase.is_finite() {
            self.phase.rem_euclid(1.0)
        } else {
            0.0
        };
        // Reduce the increment first so even an extreme finite frequency cannot
        // overflow when adding it to the existing phase.
        self.phase = (phase + (frequency * dt).rem_euclid(1.0)).rem_euclid(1.0);

        normalize(&mut targets);
        if targets.is_empty() {
            return;
        }
        if self.weights.is_empty() {
            self.weights = targets;
            return;
        }
        if dt == 0.0 {
            return;
        }
        normalize(&mut self.weights);
        let duration = if transition_seconds.is_finite() {
            transition_seconds.max(0.001)
        } else {
            0.16
        };
        // Reach 95% of the requested blend within its configured transition duration.
        let alpha = -(-3.0 * dt / duration).exp_m1();
        for (key, value) in &mut self.weights {
            let target = targets.remove(key).unwrap_or(0.0);
            *value += (target - *value) * alpha;
        }
        for (key, value) in targets {
            self.weights.insert(key, value * alpha);
        }
        self.weights.retain(|_, weight| *weight >= 0.00001);
        normalize(&mut self.weights);
    }
}
