//! Preserve authored end-effector trajectories when local joint rotations are blended.

use super::{AnimationPreview, CharacterAssets, LegRig};
use bevy::{
    animation::{
        AnimatedBy, AnimationTargetId, animated_field,
        graph::{AnimationNodeIndex, AnimationNodeType},
    },
    prelude::*,
};

#[derive(Clone, Copy)]
pub(super) struct SourceGoal {
    pub ball: Vec3,
    pub rotation: Quat,
}

#[derive(Clone, Copy)]
pub(super) struct WeightedSource {
    pub node: AnimationNodeIndex,
    pub weight: f32,
    pub pose: SourceGoal,
}

struct Joint {
    entity: Entity,
    local: Transform,
    target: Option<AnimationTargetId>,
}

pub(super) fn sources(
    world: &World,
    owner: Entity,
    rigs: [Option<LegRig>; 2],
) -> [Option<Vec<WeightedSource>>; 2] {
    if world.get::<AnimationPreview>(owner).is_some() {
        return [None, None];
    }
    rigs.map(|rig| source_poses(world, owner, rig?))
}

pub(super) fn blend_ball(sources: &[WeightedSource]) -> Option<Vec3> {
    let mut result: Option<Vec3> = None;
    let mut total = 0.0;
    for source in sources {
        total += source.weight;
        let fraction = source.weight / total;
        result = Some(match result {
            None => source.pose.ball,
            Some(previous) => previous.lerp(source.pose.ball, fraction),
        });
    }
    result
}

fn source_poses(world: &World, owner: Entity, rig: LegRig) -> Option<Vec<WeightedSource>> {
    let assets = world.get_resource::<CharacterAssets>()?;
    let clips = world.get_resource::<Assets<AnimationClip>>()?;
    let graphs = world.get_resource::<Assets<AnimationGraph>>()?;
    let graph = graphs.get(&world.get::<AnimationGraphHandle>(owner)?.0)?;
    let player = world.get::<AnimationPlayer>(owner)?;
    let target = world.get::<AnimationTargetId>(rig.ball)?;
    let mask = *graph.mask_groups.get(target)?;
    let root = graph.get(graph.root)?;
    if root.mask & mask != 0 || !matches!(root.node_type, AnimationNodeType::Blend) {
        return None;
    }
    let mut sources = Vec::new();
    for (&node, active) in player.playing_animations() {
        let Some(graph_node) = graph.get(node) else {
            continue;
        };
        if graph_node.mask & mask != 0 || graph.graph.find_edge(graph.root, node).is_none() {
            continue;
        }
        let AnimationNodeType::Clip(handle) = &graph_node.node_type else {
            continue;
        };
        let weight = active.weight() * graph_node.weight;
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let clip = clips.get(handle)?;
        let duration = clip.duration();
        if !duration.is_finite() || duration < 0.0 || !active.seek_time().is_finite() {
            return None;
        }
        // A paused weighted clip still depicts a pose. Contact-clock ownership is
        // deliberately handled separately by the phase-based anchoring system.
        sources.push((node, clip, active.seek_time().clamp(0.0, duration), weight));
    }
    sources.sort_by_key(|(node, _, _, _)| node.index());
    let chain = chain(world, owner, rig.ball)?;
    let mut result = Vec::with_capacity(sources.len());
    let mut total = 0.0;
    for (node, clip, time, weight) in sources {
        let sampled = sample_chain(&chain, clip, time, assets, rig.foot)?;
        total += weight;
        if !total.is_finite() {
            return None;
        }
        result.push(WeightedSource {
            node,
            weight,
            pose: sampled,
        });
    }
    for source in &mut result {
        source.weight /= total;
    }
    Some(result)
}

fn chain(world: &World, owner: Entity, mut entity: Entity) -> Option<Vec<Joint>> {
    let mut chain = Vec::new();
    for _ in 0..128 {
        chain.push(Joint {
            entity,
            local: *world.get::<Transform>(entity)?,
            target: world
                .get::<AnimatedBy>(entity)
                .filter(|animated| animated.0 == owner)
                .and_then(|_| world.get::<AnimationTargetId>(entity))
                .copied(),
        });
        let Some(parent) = world.get::<ChildOf>(entity) else {
            chain.reverse();
            return Some(chain);
        };
        entity = parent.parent();
    }
    None
}

fn sample_chain(
    chain: &[Joint],
    clip: &AnimationClip,
    time: f32,
    assets: &CharacterAssets,
    foot: Entity,
) -> Option<SourceGoal> {
    let mut pose = Transform::IDENTITY;
    let mut rotation = None;
    for joint in chain {
        let local = if let Some(target) = joint.target {
            let bind = assets.bind_pose.get(&target);
            Transform {
                translation: clip
                    .sample_clamped(animated_field!(Transform::translation), target, time)
                    .or_else(|| bind.map(|pose| pose.translation))?,
                rotation: clip
                    .sample_clamped(animated_field!(Transform::rotation), target, time)
                    .or_else(|| bind.map(|pose| pose.rotation))?,
                scale: clip
                    .sample_clamped(animated_field!(Transform::scale), target, time)
                    .or_else(|| bind.map(|pose| pose.scale))?,
            }
        } else {
            // Physical owner, current model offset and armature frame are read from
            // fresh locals. GlobalTransform still belongs to the preceding frame.
            joint.local
        };
        if !local.translation.is_finite()
            || !local.rotation.is_finite()
            || (local.rotation.length_squared() - 1.0).abs() > 0.01
            || !local.scale.is_finite()
            || local.scale.min_element() <= 0.0
            || local.scale.max_element() - local.scale.min_element() > 0.0001
        {
            return None;
        }
        pose = pose.mul_transform(local);
        if joint.entity == foot {
            rotation = Some(pose.rotation.normalize());
        }
    }
    pose.translation.is_finite().then_some(SourceGoal {
        ball: pose.translation,
        rotation: rotation?,
    })
}
