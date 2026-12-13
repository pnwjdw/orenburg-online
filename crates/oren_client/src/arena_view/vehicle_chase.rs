//! Render-only heading and mouse orbit state for the ordinary vehicle camera.

use bevy::prelude::{Quat, Vec2, Vec3};
use oren_shared::NetId;
use std::f32::consts::{PI, TAU};

const HEADING_RESPONSE: f32 = 9.0;
const RECENTER_DELAY_SECONDS: f32 = 1.15;
const RECENTER_MIN_SPEED_MPS: f32 = 1.5;
const RECENTER_FULL_SPEED_MPS: f32 = 12.0;
const PITCH_LIMIT: f32 = 0.65;
const POINTER_EPSILON: f32 = 0.00001;

#[derive(Clone, Copy)]
pub(super) struct ChaseInput {
    pub id: NetId,
    pub heading: Option<f32>,
    pub forward_speed_mps: f32,
    pub dt: f32,
    pub mouse_radians: [f32; 2],
    pub pointer_owned: bool,
    pub looking_back: bool,
}

#[derive(Default)]
pub(super) struct VehicleChase {
    vehicle: Option<NetId>,
    heading: f32,
    offset: [f32; 2],
    idle_seconds: f32,
}

impl VehicleChase {
    /// Sample the exterior chase angles. The C view renders separately.
    pub(super) fn aim(&mut self, input: ChaseInput) -> [f32; 2] {
        let dt = input.dt.clamp(0.0, 0.1);
        if self.vehicle != Some(input.id) {
            *self = Self {
                vehicle: Some(input.id),
                heading: input.heading.unwrap_or_default(),
                ..Self::default()
            };
        }
        if let Some(heading) = input.heading {
            let change = wrap_yaw(heading - self.heading);
            self.heading = wrap_yaw(self.heading + change * response(HEADING_RESPONSE, dt));
        }

        // Retain the orbit while using C, the chat, pause or an unfocused window.
        if input.pointer_owned && !input.looking_back {
            let [yaw, pitch] = input.mouse_radians;
            if yaw.abs().max(pitch.abs()) > POINTER_EPSILON {
                self.offset[0] = wrap_yaw(self.offset[0] + yaw);
                self.offset[1] = (self.offset[1] + pitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
                self.idle_seconds = 0.0;
            } else {
                let pending = RECENTER_DELAY_SECONDS - self.idle_seconds;
                self.idle_seconds = (self.idle_seconds + dt).min(RECENTER_DELAY_SECONDS);
                let active_time = (dt - pending).max(0.0);
                let speed = input.forward_speed_mps.abs();
                let motion = ((speed - RECENTER_MIN_SPEED_MPS)
                    / (RECENTER_FULL_SPEED_MPS - RECENTER_MIN_SPEED_MPS))
                    .clamp(0.0, 1.0);
                let retained = (-4.2 * motion * active_time).exp();
                self.offset = self.offset.map(|angle| angle * retained);
            }
        }
        [wrap_yaw(self.heading + self.offset[0]), self.offset[1]]
    }

    pub(super) fn cabin_aim(
        &mut self,
        heading: Option<f32>,
        yaw_limit: f32,
        pitch_limit: f32,
    ) -> [f32; 2] {
        self.offset[0] = self.offset[0].clamp(-yaw_limit, yaw_limit);
        self.offset[1] = self.offset[1].clamp(-pitch_limit, pitch_limit);
        [
            wrap_yaw(heading.unwrap_or(self.heading) + self.offset[0]),
            self.offset[1],
        ]
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Horizontal heading of model -Z and signed speed along that axis.
/// A vehicle pointing straight up has no new usable heading.
pub(super) fn chassis_direction(rotation: Quat, velocity: Vec3) -> (Option<f32>, f32) {
    let front = rotation * Vec3::NEG_Z;
    let horizontal = Vec2::new(front.x, front.z);
    if horizontal.length_squared() < 0.0001 {
        return (None, 0.0);
    }
    let direction = horizontal.normalize();
    (
        Some((-direction.x).atan2(-direction.y)),
        direction.dot(Vec2::new(velocity.x, velocity.z)),
    )
}

fn wrap_yaw(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

fn response(rate: f32, dt: f32) -> f32 {
    1.0 - (-rate * dt).exp()
}
