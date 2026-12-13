use super::*;
use oren_shared::{PlayerSnapshot, VehicleSnapshot};

pub(super) fn location(
    item: &Object,
    players: &[PlayerSnapshot],
    vehicles: &[VehicleSnapshot],
) -> Transform {
    match item.support {
        Support::Held { player } => {
            if let Some(actor) = players.iter().find(|p| p.identity.entity.get() == player) {
                return carry(
                    Vec3::from_array(actor.position),
                    actor.body_yaw,
                    actor.capsule_radius,
                    item.size[2],
                );
            }
        }
        Support::Bed {
            vehicle,
            local,
            yaw,
        } => {
            if let Some(car) = vehicles.iter().find(|v| v.id.get() == vehicle) {
                let rotation = Quat::from_array(car.pose.rotation);
                return Transform::from_translation(
                    Vec3::from_array(car.pose.position) + rotation * Vec3::from_array(local),
                )
                .with_rotation(rotation * Quat::from_rotation_y(yaw));
            }
        }
        Support::Ground | Support::Seated { .. } => {}
    }
    let (position, yaw) = item.pose();
    Transform::from_translation(Vec3::from_array(position))
        .with_rotation(Quat::from_rotation_y(yaw))
}

pub(super) fn carry(center: Vec3, yaw: f32, radius: f32, depth: f32) -> Transform {
    let turn = Quat::from_rotation_y(yaw);
    let distance = radius + 0.5 * depth + 0.045;
    Transform::from_translation(center + Vec3::Y * 0.22 + turn * Vec3::NEG_Z * distance)
        .with_rotation(turn)
}

pub(super) fn hands(item: &Object, pose: &Transform) -> ArmTarget {
    let [width, height, depth] = item.size;
    // The box is supported at the two side faces. On the other two props
    // the wrists trail the handles by the length of a curled palm.
    let (x, y, z, grip) = match item.kind {
        Kind::Bag => (0.17 * width, 0.425 * height, 0.16 * depth + 0.044, 0.80),
        Kind::Can => (0.135 * width, 0.425 * height, 0.062, 0.88),
        // Keep the wrist just outside the near corner. The palm continues
        // forward and inwards from here on both native rigs.
        _ => (0.5 * width + 0.058, 0.035 * height, 0.44 * depth, 0.18),
    };
    ArmTarget {
        right: pose.transform_point(Vec3::new(x, y, z)),
        left: Some(pose.transform_point(Vec3::new(-x, y, z))),
        weight: 1.0,
        torso_yaw: 0.0,
        chest_rock: Vec3::ZERO,
        grip,
    }
}

pub(super) fn pelvis(seat: Vec3, height: f32) -> Vec3 {
    seat + Vec3::Y * (0.056 * height)
}
