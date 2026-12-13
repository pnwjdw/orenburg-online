//! Secondary cloth motion: the garment mesh of every skin carries four morph
//! targets (trail back, trail sideways, flutter, lift). A damped spring per
//! character drives them from the garment node's own world motion, so a running
//! hem trails and swings, turns throw it sideways and falls lift it.

use bevy::{
    mesh::{
        morph::MorphWeights,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};

/// glTF node of the skinned character mesh whose garment primitives carry morphs.
pub(crate) const GARMENT_NODE: &str = "CharacterMesh";
/// Motion targets (trail back, flare +x, flare -x, lift), then hip correctives.
const MOTION: usize = 4;
const TARGETS: usize = MOTION + 2;

/// Hip corrective weight for the thigh's rotation away from its bind pose
/// relative to the pelvis (radians). The asset test applies the same curve.
pub fn hip_corrective(angle: f32) -> f32 {
    let t = ((angle.to_degrees() - 12.0) / (75.0 - 12.0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Pelvis and thigh joints of one skinned model with their bind relation.
#[derive(Component)]
pub(crate) struct HipRig {
    pelvis: Entity,
    thighs: [Entity; 2],
    bind: [Quat; 2],
}
/// Spring stiffness (1/s²) and damping ratio: slightly underdamped like cotton.
const STIFFNESS: f32 = 90.0;
const DAMPING: f32 = 0.45;

/// Per-garment spring state.
#[derive(Component, Default)]
pub(crate) struct ClothSway {
    previous: Option<Vec3>,
    velocity: Vec3,
    acceleration: Vec3,
    value: [f32; 3],
    speed: [f32; 3],
    phase: f32,
}

/// Targets for (trail back, trail side, lift) from local velocity/acceleration (+Z forward).
pub(crate) fn sway_targets(velocity: Vec3, acceleration: Vec3, vertical: f32) -> [f32; 3] {
    [
        ((velocity.z / 6.0).clamp(-0.4, 1.0) * 0.9 + (acceleration.z * 0.04).clamp(-0.4, 0.4))
            .clamp(-0.5, 1.2),
        (-velocity.x / 6.0 - acceleration.x * 0.03).clamp(-1.0, 1.0),
        (-vertical / 4.0).clamp(0.0, 1.0),
    ]
}

/// One integration step of the damped spring; returns the new (value, speed).
pub(crate) fn spring(value: f32, speed: f32, target: f32, dt: f32) -> (f32, f32) {
    let damping = 2.0 * DAMPING * STIFFNESS.sqrt();
    let speed = speed + (STIFFNESS * (target - value) - damping * speed) * dt;
    (value + speed * dt, speed)
}

pub(crate) fn sway(
    // Minimal (headless) apps have no clock: cloth then simply rests.
    time: Option<Res<Time>>,
    mut commands: Commands,
    mut garments: Query<(
        Entity,
        &Name,
        &GlobalTransform,
        &mut MorphWeights,
        Option<&mut ClothSway>,
    )>,
) {
    let Some(time) = time else {
        return;
    };
    let dt = time.delta_secs();
    if dt.is_nan() || dt <= 0.0 {
        return;
    }
    let dt = dt.min(0.05);
    for (entity, name, transform, mut weights, state) in &mut garments {
        if name.as_str() != GARMENT_NODE || weights.weights().len() < TARGETS {
            continue;
        }
        let Some(mut state) = state else {
            commands.entity(entity).insert(ClothSway::default());
            continue;
        };
        let (_, rotation, position) = transform.to_scale_rotation_translation();
        let measured = state
            .previous
            .map(|previous| (position - previous) / dt)
            .unwrap_or(Vec3::ZERO);
        state.previous = Some(position);
        // Teleports (respawn, skin swap) must not fling the cloth.
        let measured = if measured.length() > 30.0 || !measured.is_finite() {
            state.velocity
        } else {
            measured
        };
        let blend = 1.0 - (-dt * 12.0).exp();
        let velocity = state.velocity.lerp(measured, blend);
        let acceleration = state
            .acceleration
            .lerp((velocity - state.velocity) / dt, blend * 0.5);
        state.velocity = velocity;
        state.acceleration = acceleration;
        let inverse = rotation.inverse();
        let targets = sway_targets(inverse * velocity, inverse * acceleration, velocity.y);
        for slot in 0..3 {
            let (value, speed) = spring(state.value[slot], state.speed[slot], targets[slot], dt);
            state.value[slot] = value.clamp(-1.5, 1.5);
            state.speed[slot] = speed;
        }
        let pace = Vec2::new(velocity.x, velocity.z).length();
        state.phase = (state.phase + dt * (5.0 + 1.5 * pace)) % std::f32::consts::TAU;
        let flutter = (pace / 5.0).clamp(0.0, 1.0) * 0.8 * state.phase.sin();
        // Every motion morph only moves fabric outward: weights stay non-negative.
        let side = state.value[1];
        let values = [
            (state.value[0].max(0.0) + flutter.abs() * 0.5).min(1.5),
            side.max(0.0),
            (-side).max(0.0),
            (state.value[2] + flutter.abs() * 0.2).clamp(0.0, 1.5),
        ];
        let current = weights.weights_mut();
        for (slot, value) in values.into_iter().enumerate() {
            if (current[slot] - value).abs() > 1e-4 {
                current[slot] = value;
            }
        }
    }
}

/// Drive the hip correctives from the actual thigh rotation of each model.
pub(crate) fn hips(
    mut commands: Commands,
    binds: Option<Res<Assets<SkinnedMeshInverseBindposes>>>,
    mut garments: Query<(Entity, &Name, &Children, &mut MorphWeights, Option<&HipRig>)>,
    skins: Query<&SkinnedMesh>,
    names: Query<&Name>,
    transforms: Query<&GlobalTransform>,
) {
    let Some(binds) = binds else {
        return;
    };
    for (entity, name, children, mut weights, rig) in &mut garments {
        if name.as_str() != GARMENT_NODE || weights.weights().len() < TARGETS {
            continue;
        }
        let Some(rig) = rig else {
            let Some(skin) = children.iter().find_map(|child| skins.get(child).ok()) else {
                continue;
            };
            let Some(inverse) = binds.get(&skin.inverse_bindposes) else {
                continue;
            };
            let find = |wanted: &str| {
                skin.joints
                    .iter()
                    .position(|joint| names.get(*joint).is_ok_and(|name| name.as_str() == wanted))
            };
            let (Some(pelvis), Some(left), Some(right)) =
                (find("pelvis"), find("thigh_l"), find("thigh_r"))
            else {
                continue;
            };
            let world = |index: usize| {
                inverse
                    .get(index)
                    .map(|matrix| matrix.inverse().to_scale_rotation_translation().1)
            };
            let (Some(pelvis_bind), Some(left_bind), Some(right_bind)) =
                (world(pelvis), world(left), world(right))
            else {
                continue;
            };
            commands.entity(entity).insert(HipRig {
                pelvis: skin.joints[pelvis],
                thighs: [skin.joints[left], skin.joints[right]],
                bind: [
                    pelvis_bind.inverse() * left_bind,
                    pelvis_bind.inverse() * right_bind,
                ],
            });
            continue;
        };
        let Ok(pelvis) = transforms.get(rig.pelvis) else {
            continue;
        };
        let pelvis = pelvis.to_scale_rotation_translation().1;
        let current = weights.weights_mut();
        for (side, thigh) in rig.thighs.iter().enumerate() {
            let Ok(thigh) = transforms.get(*thigh) else {
                continue;
            };
            let relative = pelvis.inverse() * thigh.to_scale_rotation_translation().1;
            let weight = hip_corrective(relative.angle_between(rig.bind[side]));
            if (current[MOTION + side] - weight).abs() > 1e-4 {
                current[MOTION + side] = weight;
            }
        }
    }
}
