//! Two gestures missing from the authored full-body library. Pose the canonical
//! animated skeleton before retargeting. The same rotations drive native skins.
use super::{AnimationPreview, CharacterVisual, foot_plant::world_pose};
use bevy::{animation::AnimatedBy, prelude::*};

#[derive(Component, Clone, Copy)]
/// A transient overlay on a standing actor. The application owns the clock.
pub struct RaisedHands {
    /// Wave the right hand, or hold both hands up.
    pub wave: bool,
    /// Time from the beginning of the action, in seconds.
    pub seconds: f32,
}

impl RaisedHands {
    /// Duration including the raise and return to rest.
    pub const WAVE_SECONDS: f32 = 2.25;

    fn weight(self) -> f32 {
        let t = if self.wave {
            self.seconds.min(Self::WAVE_SECONDS - self.seconds)
        } else {
            self.seconds
        };
        let t = (t / 0.35).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

#[derive(Component, Clone, Copy)]
struct Arms {
    model: Entity,
    sides: [[Entity; 6]; 2],
}

fn bind(world: &World, owner: Entity, model: Entity) -> Option<Arms> {
    let mut arms = Arms {
        model,
        sides: [[Entity::PLACEHOLDER; 6]; 2],
    };
    let mut stack = vec![model];
    for _ in 0..8192 {
        let Some(joint) = stack.pop() else { break };
        if let Some(children) = world.get::<Children>(joint) {
            stack.extend(children.iter());
        }
        if world
            .get::<AnimatedBy>(joint)
            .is_none_or(|actor| actor.0 != owner)
        {
            continue;
        }
        let Some((name, side)) = world
            .get::<Name>(joint)
            .and_then(|name| name.as_str().rsplit_once('_'))
        else {
            continue;
        };
        let index = match side {
            "r" => 0,
            "l" => 1,
            _ => continue,
        };
        let Some(slot) = [
            "upperarm",
            "lowerarm",
            "hand",
            "middle_01",
            "index_01",
            "pinky_01",
        ]
        .iter()
        .position(|&part| name.eq_ignore_ascii_case(part)) else {
            continue;
        };
        arms.sides[index][slot] = joint;
    }
    arms.sides
        .iter()
        .flatten()
        .all(|&joint| joint != Entity::PLACEHOLDER)
        .then_some(arms)
}

fn position(world: &World, joint: Entity) -> Option<Vec3> {
    Some(world_pose(world, joint)?.translation)
}

/// Rotate in the current parent frame. The rig's own translations and bone
/// lengths stay intact, including nonstandard bind rotations and body scales.
fn direct(world: &mut World, joint: Entity, tip: Entity, target: Vec3, weight: f32) -> Option<()> {
    let origin = position(world, joint)?;
    let from = (position(world, tip)? - origin).try_normalize()?;
    let turn = Quat::from_rotation_arc(from, target.try_normalize()?);
    rotate(world, joint, turn, weight)
}

fn rotate(world: &mut World, joint: Entity, delta: Quat, weight: f32) -> Option<()> {
    let parent = world.get::<ChildOf>(joint)?.parent();
    let rotation = world_pose(world, parent)?.rotation;
    let local = rotation.inverse() * delta * rotation;
    let mut pose = world.get_mut::<Transform>(joint)?;
    let target = (local * pose.rotation).normalize();
    if target.is_finite() {
        pose.rotation = pose.rotation.slerp(target, weight).normalize();
    }
    Some(())
}

fn raise(
    world: &mut World,
    joints: [Entity; 6],
    body: Quat,
    side: f32,
    cue: RaisedHands,
) -> Option<()> {
    let [shoulder, elbow, wrist, middle, index, pinky] = joints;
    let weight = cue.weight();
    let outward = body * Vec3::X * side;
    let front = body * Vec3::NEG_Z;
    let sweep = if cue.wave {
        ((cue.seconds - 0.35) * 11.5).sin()
    } else {
        0.0
    };
    let upper = outward * 0.76 + front * 0.30 + Vec3::Y * 0.34;
    let lower = Vec3::Y + outward * (0.32 * sweep - 0.12) + front * 0.13;
    let fingers = (lower + outward * (sweep * 0.17)).normalize();
    direct(world, shoulder, elbow, upper, weight)?;
    direct(world, elbow, wrist, lower, weight)?;
    direct(world, wrist, middle, fingers, weight)?;
    // Rotate the palm outwards about the fingers, without moving the wrist.
    let axis = (position(world, middle)? - position(world, wrist)?).try_normalize()?;
    let across = (position(world, pinky)? - position(world, index)?)
        .reject_from_normalized(axis)
        .try_normalize()?;
    let goal = outward.reject_from_normalized(axis).try_normalize()?;
    let angle = axis.dot(across.cross(goal)).atan2(across.dot(goal));
    rotate(world, wrist, Quat::from_axis_angle(axis, angle), weight)
}

pub(super) fn pose(world: &mut World) {
    let actors: Vec<_> = world
        .query_filtered::<(Entity, &CharacterVisual, &Transform, &RaisedHands), Without<AnimationPreview>>()
        .iter(world)
        .filter_map(|(owner, actor, root, cue)| {
            Some((owner, actor.active_model()?, root.rotation, *cue))
        }).collect();
    for (owner, model, body, cue) in actors {
        if !cue.seconds.is_finite()
            || cue.weight() <= 0.0
            || super::swimming::owns_pose(world, owner)
        {
            continue;
        }
        let arms = if let Some(cached) = world.get::<Arms>(owner).filter(|arms| arms.model == model)
        {
            *cached
        } else if let Some(arms) = bind(world, owner, model) {
            world.entity_mut(owner).insert(arms);
            arms
        } else {
            continue;
        };
        let _ = raise(world, arms.sides[0], body, 1.0, cue);
        if !cue.wave {
            let _ = raise(world, arms.sides[1], body, -1.0, cue);
        }
    }
}
