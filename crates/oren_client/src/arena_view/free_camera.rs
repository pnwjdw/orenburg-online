//! Free-camera pose and input integration, independent of character intent.

use bevy::{
    math::{EulerRot, Quat, Vec3},
    prelude::Resource,
};

/// Installs interactive flight only in the normal game and its native proof.
#[derive(Resource)]
pub(crate) struct Enabled;

const DEFAULT_SPEED: f32 = 12.0;
const MIN_SPEED: f32 = 1.5;
const MAX_SPEED: f32 = 120.0;
const SHIFT_MULTIPLIER: f32 = 3.0;
const WHEEL_MULTIPLIER: f32 = 1.35;
const PITCH_LIMIT: f32 = 1.52;
const MAX_FRAME_SECONDS: f32 = 0.1;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FlightInput {
    /// Camera-relative right, world up, camera-relative forward.
    pub movement: Vec3,
    pub mouse_radians: [f32; 2],
    pub wheel_lines: f32,
    pub boost: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FlightPose {
    position: Vec3,
    yaw: f32,
    pitch: f32,
    speed: f32,
}

impl FlightPose {
    pub(super) fn from_camera(position: Vec3, orientation: Quat) -> Option<Self> {
        if !position.is_finite() || !orientation.is_finite() || !orientation.is_normalized() {
            return None;
        }
        let (yaw, pitch, _) = orientation.to_euler(EulerRot::YXZ);
        Some(Self {
            position,
            yaw,
            pitch,
            speed: DEFAULT_SPEED,
        })
    }

    pub(super) fn step(&mut self, input: FlightInput, seconds: f32) {
        let [yaw, pitch] = input.mouse_radians;
        if yaw.is_finite() && pitch.is_finite() && (yaw != 0.0 || pitch != 0.0) {
            self.yaw = (self.yaw + yaw).rem_euclid(std::f32::consts::TAU);
            self.pitch = (self.pitch + pitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }
        if input.wheel_lines.is_finite() {
            self.speed =
                (self.speed * WHEEL_MULTIPLIER.powf(input.wheel_lines)).clamp(MIN_SPEED, MAX_SPEED);
        }
        if !input.movement.is_finite() || !seconds.is_finite() {
            return;
        }
        let axis = input.movement.clamp_length_max(1.0);
        let local = self.orientation();
        let movement = (local * (Vec3::X * axis.x + Vec3::NEG_Z * axis.z) + Vec3::Y * axis.y)
            .clamp_length_max(1.0);
        let speed = self.speed * if input.boost { SHIFT_MULTIPLIER } else { 1.0 };
        self.position += movement * speed * seconds.clamp(0.0, MAX_FRAME_SECONDS);
    }

    pub(super) fn position(self) -> Vec3 {
        self.position
    }

    pub(super) fn orientation(self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch)
    }
}
