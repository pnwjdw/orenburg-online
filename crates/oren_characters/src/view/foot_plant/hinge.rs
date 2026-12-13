//! A bounded update of the procedural knee plane in its authored calf basis.

use bevy::prelude::Vec3;

/// Transport by the authored calf transform happens outside this function.
/// Only the extra change of the local hinge estimate is limited; neither the
/// source pose nor the end-effector target is interpolated here.
pub(super) fn advance(
    previous: Option<Vec3>,
    desired: Option<Vec3>,
    dt: f32,
    maximum_radians_per_second: f32,
) -> Option<Vec3> {
    let previous = previous.and_then(Vec3::try_normalize);
    if !dt.is_finite()
        || dt < 0.0
        || !maximum_radians_per_second.is_finite()
        || maximum_radians_per_second <= 0.0
    {
        return previous;
    }
    let Some(mut desired) = desired.and_then(Vec3::try_normalize) else {
        return previous;
    };
    let Some(previous) = previous else {
        return Some(desired);
    };
    // A plane has two equivalent normals. Preserve the established knee side
    // through a tiny authored hyperextension instead of taking a 180° arc.
    if previous.dot(desired) < 0.0 {
        desired = -desired;
    }
    let cross = previous.cross(desired);
    let sine = cross.length();
    let angle = sine.atan2(previous.dot(desired).clamp(-1.0, 1.0));
    let step = maximum_radians_per_second * dt.min(0.1);
    if angle <= step {
        return Some(desired);
    }
    if step == 0.0 {
        return Some(previous);
    }
    // atan2 retains small measured angles that an acos/identity threshold
    // loses. Hemisphere alignment bounds this arc by pi/2, so the tangent is
    // unambiguous whenever a nonzero step is still required.
    let tangent = cross.cross(previous).try_normalize()?;
    let (sine, cosine) = step.sin_cos();
    (previous * cosine + tangent * sine).try_normalize()
}
