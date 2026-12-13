//! Arms on a held item: after the animation layers and foot contact, a two-bone
//! IK moves the right wrist to the grip and the left wrist to the handguard
//! (§9: the left hand holds the handguard through IK). The client publishes
//! world targets per character; nothing here decides gameplay.
use super::{CharacterVisual, foot_plant};
use bevy::prelude::*;
use oren_shared::NetId;
use std::collections::BTreeMap;

const RIGHT: [&str; 3] = ["upperarm_r", "lowerarm_r", "hand_r"];
const LEFT: [&str; 3] = ["upperarm_l", "lowerarm_l", "hand_l"];
const SPINE: [&str; 3] = ["spine_01", "spine_02", "spine_03"];
const NECK: &str = "neck_01";

/// Where a character's wrists should be this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArmTarget {
    /// Right wrist, world metres.
    pub right: Vec3,
    /// Left wrist, world metres, when the item takes two hands.
    pub left: Option<Vec3>,
    /// Blend from the animated pose (0) to the targets (1).
    pub weight: f32,
    /// Turn of the shoulders to the right, radians, spread over the spine
    /// before the arms reach: a rifle stance brings the left shoulder forward
    /// so the support hand gets to the handguard. The neck turns back so the
    /// head stays on the sight line.
    pub torso_yaw: f32,
    /// Recoil rock of the upper chest, a world rotation vector (axis times
    /// radians), applied before the arms reach so they stay on the weapon.
    pub chest_rock: Vec3,
    /// Fingers closed round the grip and handguard, 0 (open) to 1.
    pub grip: f32,
}

/// Arm targets published by the presentation for the current frame.
#[derive(Default, Resource, Debug)]
pub struct ArmTargets(pub BTreeMap<NetId, ArmTarget>);

/// Cached arm joints of one model.
#[derive(Component, Clone, Copy)]
struct ArmRig {
    model: Entity,
    right: [Entity; 3],
    left: [Entity; 3],
    spine: [Option<Entity>; 3],
    neck: Option<Entity>,
    fingers: [Option<Hand>; 2],
}

/// Finger joints of one hand: index, middle, ring and pinky, three each,
/// and the thumb base that marks the palm side.
#[derive(Clone, Copy)]
struct Hand {
    fingers: [[Entity; 3]; 4],
    thumb: Entity,
}

fn hand(world: &World, model: Entity, side: &str) -> Option<Hand> {
    let joint =
        |finger: &str, segment: usize| find(world, model, &format!("{finger}_0{segment}_{side}"));
    let chain = |finger: &str| -> Option<[Entity; 3]> {
        Some([joint(finger, 1)?, joint(finger, 2)?, joint(finger, 3)?])
    };
    Some(Hand {
        fingers: [
            chain("index")?,
            chain("middle")?,
            chain("ring")?,
            chain("pinky")?,
        ],
        thumb: joint("thumb", 1)?,
    })
}

fn find(world: &World, root: Entity, name: &str) -> Option<Entity> {
    let mut pending = vec![root];
    for _ in 0..8_192 {
        let entity = pending.pop()?;
        if world
            .get::<Name>(entity)
            .is_some_and(|candidate| candidate.as_str().eq_ignore_ascii_case(name))
        {
            return Some(entity);
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    None
}

fn rig(world: &World, model: Entity) -> Option<ArmRig> {
    let chain = |names: [&str; 3]| -> Option<[Entity; 3]> {
        Some([
            find(world, model, names[0])?,
            find(world, model, names[1])?,
            find(world, model, names[2])?,
        ])
    };
    Some(ArmRig {
        model,
        right: chain(RIGHT)?,
        left: chain(LEFT)?,
        spine: SPINE.map(|name| find(world, model, name)),
        neck: find(world, model, NECK),
        fingers: [hand(world, model, "r"), hand(world, model, "l")],
    })
}

/// New local rotations of shoulder, elbow and wrist that bring the wrist to
/// `target` while the hand keeps its world orientation relative to the forearm.
/// `parent` is the world rotation of the shoulder's parent.
pub(crate) fn solve_arm(
    shoulder: Transform,
    elbow: Transform,
    wrist: Transform,
    parent: Quat,
    target: Vec3,
) -> Option<[Quat; 3]> {
    // A straight arm has no authored bend plane: elbows then bend down.
    let bend = Vec3::NEG_Y;
    let solution = foot_plant::solve_two_bone(
        shoulder.translation,
        elbow.translation,
        wrist.translation,
        target,
        bend,
        None,
    )?;
    let upper_delta = foot_plant::leg_rotation_arc(
        (elbow.translation - shoulder.translation).normalize(),
        (solution.knee - shoulder.translation).normalize(),
    );
    let lower_delta = foot_plant::leg_rotation_arc(
        (upper_delta * (wrist.translation - elbow.translation)).normalize(),
        (solution.ankle - solution.knee).normalize(),
    );
    let upper = (upper_delta * shoulder.rotation).normalize();
    let lower = (lower_delta * upper_delta * elbow.rotation).normalize();
    let hand = (lower_delta * upper_delta * wrist.rotation).normalize();
    let local = [
        (parent.inverse() * upper).normalize(),
        (upper.inverse() * lower).normalize(),
        (lower.inverse() * hand).normalize(),
    ];
    local
        .iter()
        .all(|rotation| rotation.is_finite())
        .then_some(local)
}

/// Turn a joint about the world vertical by `angle` (positive: to the right,
/// seen from above), keeping its children attached.
fn turn_joint(world: &mut World, joint: Entity, angle: f32) {
    let Some(pose) = foot_plant::world_pose(world, joint) else {
        return;
    };
    let parent = world
        .get::<ChildOf>(joint)
        .and_then(|parent| foot_plant::world_pose(world, parent.parent()))
        .map_or(Quat::IDENTITY, |pose| pose.rotation);
    let turned = Quat::from_rotation_y(-angle) * pose.rotation;
    let local = (parent.inverse() * turned).normalize();
    if local.is_finite()
        && let Some(mut transform) = world.get_mut::<Transform>(joint)
    {
        transform.rotation = local;
    }
}

/// Spread a shoulder turn over the spine and give it back at the neck.
fn turn_torso(world: &mut World, arms: &ArmRig, yaw: f32) {
    if yaw.abs() < 1e-4 {
        return;
    }
    let joints: Vec<Entity> = arms.spine.iter().flatten().copied().collect();
    if joints.is_empty() {
        return;
    }
    let share = yaw / joints.len() as f32;
    for joint in joints {
        turn_joint(world, joint, share);
    }
    if let Some(neck) = arms.neck {
        turn_joint(world, neck, -yaw);
    }
}

/// Rotate a joint by a world rotation, keeping its children attached.
fn rotate_joint(world: &mut World, joint: Entity, delta: Quat) {
    let Some(pose) = foot_plant::world_pose(world, joint) else {
        return;
    };
    let parent = world
        .get::<ChildOf>(joint)
        .and_then(|parent| foot_plant::world_pose(world, parent.parent()))
        .map_or(Quat::IDENTITY, |pose| pose.rotation);
    let local = (parent.inverse() * delta * pose.rotation).normalize();
    if local.is_finite()
        && let Some(mut transform) = world.get_mut::<Transform>(joint)
    {
        transform.rotation = local;
    }
}

/// Close the fingers about the knuckle line towards the palm (the side of
/// the thumb base), base joints least and middle joints most.
fn curl_fingers(world: &mut World, hand: Hand, amount: f32) {
    if amount < 1e-3 {
        return;
    }
    let at =
        |world: &World, entity| foot_plant::world_pose(world, entity).map(|pose| pose.translation);
    let (Some(index), Some(pinky), Some(middle), Some(middle_tip), Some(thumb)) = (
        at(world, hand.fingers[0][0]),
        at(world, hand.fingers[3][0]),
        at(world, hand.fingers[1][0]),
        at(world, hand.fingers[1][1]),
        at(world, hand.thumb),
    ) else {
        return;
    };
    let across = (pinky - index).normalize_or_zero();
    let along = (middle_tip - middle).normalize_or_zero();
    let towards = across.cross(along);
    if across == Vec3::ZERO || towards.length_squared() < 1e-6 {
        return;
    }
    let sign = if (thumb - middle).dot(towards) >= 0.0 {
        1.0
    } else {
        -1.0
    };
    for chain in hand.fingers {
        for (joint, bend) in chain.into_iter().zip([0.75, 1.0, 0.7]) {
            rotate_joint(
                world,
                joint,
                Quat::from_axis_angle(across, sign * bend * amount),
            );
        }
    }
}

/// Rotate the upper chest by a world rotation vector.
fn rock_chest(world: &mut World, arms: &ArmRig, rock: Vec3) {
    let angle = rock.length();
    let Some(chest) = arms.spine[2] else {
        return;
    };
    if angle < 1e-5 || !angle.is_finite() {
        return;
    }
    let Some(pose) = foot_plant::world_pose(world, chest) else {
        return;
    };
    let parent = world
        .get::<ChildOf>(chest)
        .and_then(|parent| foot_plant::world_pose(world, parent.parent()))
        .map_or(Quat::IDENTITY, |pose| pose.rotation);
    let rocked = Quat::from_axis_angle(rock / angle, angle) * pose.rotation;
    let local = (parent.inverse() * rocked).normalize();
    if local.is_finite()
        && let Some(mut transform) = world.get_mut::<Transform>(chest)
    {
        transform.rotation = local;
    }
}

fn reach_arm(world: &mut World, joints: [Entity; 3], target: Vec3, weight: f32) {
    let (Some(shoulder), Some(elbow), Some(wrist)) = (
        foot_plant::world_pose(world, joints[0]),
        foot_plant::world_pose(world, joints[1]),
        foot_plant::world_pose(world, joints[2]),
    ) else {
        return;
    };
    let parent = world
        .get::<ChildOf>(joints[0])
        .and_then(|parent| foot_plant::world_pose(world, parent.parent()))
        .map_or(Quat::IDENTITY, |pose| pose.rotation);
    let goal = wrist.translation.lerp(target, weight.clamp(0.0, 1.0));
    let Some(local) = solve_arm(shoulder, elbow, wrist, parent, goal) else {
        return;
    };
    for (entity, rotation) in joints.into_iter().zip(local) {
        if let Some(mut transform) = world.get_mut::<Transform>(entity) {
            transform.rotation = rotation;
        }
    }
}

/// Apply the published arm targets. Runs after foot contact and before the
/// supplied-skin retarget, so every skin follows the same driver skeleton.
pub(super) fn reach(world: &mut World) {
    let Some(targets) = world.get_resource::<ArmTargets>() else {
        return;
    };
    if targets.0.is_empty() {
        return;
    }
    let targets = targets.0.clone();
    let owners: Vec<(NetId, Option<Entity>, Entity)> = world
        .query::<(Entity, &CharacterVisual)>()
        .iter(world)
        .map(|(entity, visual)| (visual.id(), visual.active_model, entity))
        .collect();
    for (id, model, owner) in owners {
        let (Some(target), Some(model)) = (targets.get(&id), model) else {
            continue;
        };
        if super::swimming::owns_pose(world, owner) {
            continue;
        }
        let cached = world
            .get::<ArmRig>(owner)
            .copied()
            .filter(|rig| rig.model == model);
        let Some(arms) = cached.or_else(|| rig(world, model)) else {
            continue;
        };
        if cached.is_none() {
            world.entity_mut(owner).insert(arms);
        }
        turn_torso(
            world,
            &arms,
            target.torso_yaw * target.weight.clamp(0.0, 1.0),
        );
        rock_chest(
            world,
            &arms,
            target.chest_rock * target.weight.clamp(0.0, 1.0),
        );
        reach_arm(world, arms.right, target.right, target.weight);
        if let Some(left) = target.left {
            reach_arm(world, arms.left, left, target.weight);
        }
        let grip = target.grip * target.weight.clamp(0.0, 1.0);
        if let Some(right) = arms.fingers[0] {
            curl_fingers(world, right, grip);
        }
        if let (Some(left), Some(_)) = (arms.fingers[1], target.left) {
            curl_fingers(world, left, grip);
        }
    }
}
