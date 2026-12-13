//! A one-sided bound for the authored twist about the wings' parent Z axis.

use bevy::prelude::Quat;

const KNEE: f32 = 10.0_f32.to_radians();

pub(super) fn unit_quaternion(value: Quat) -> bool {
    value.is_finite() && (value.length_squared() - 1.0).abs() < 0.001
}

pub(super) fn forward_rotation(authored: Quat, neutral: Quat, bound: f32) -> Quat {
    if !unit_quaternion(authored)
        || !unit_quaternion(neutral)
        || !bound.is_finite()
        || bound <= KNEE
    {
        return authored;
    }
    let delta = authored * neutral.conjugate();
    let twist = Quat::from_xyzw(0.0, 0.0, delta.z, delta.w);
    if twist.length_squared() < 1e-10 {
        return authored;
    }
    let twist = if twist.w < 0.0 { -twist } else { twist }.normalize();
    let angle = 2.0 * twist.z.atan2(twist.w);
    if angle >= -KNEE {
        return authored;
    }
    let room = bound - KNEE;
    let fitted = -KNEE - room * ((-angle - KNEE) / room).tanh();
    let swing = delta * twist.conjugate();
    (swing * Quat::from_rotation_z(fitted) * neutral).normalize()
}
