//! Preserve the authored torso frame across independently masked directional legs.

use super::{AnimationPreview, CharacterAssets, directional::RigJoint};
use crate::animation::Layer;
use bevy::{
    animation::{AnimatedBy, AnimationTargetId, animated_field, graph::AnimationNodeIndex},
    prelude::*,
};
use std::collections::BTreeMap;

/// The original authored source behind a directly connected masked graph node.
pub(super) struct PoseSource {
    /// Original clip, before the directional root and spine corrections.
    pub clip: Handle<AnimationClip>,
    /// The exclusive body mask used by this node.
    pub layer: Layer,
    /// Whether the derived node reads its source backwards.
    pub reverse: bool,
}

struct Boundary {
    name: String,
    target: AnimationTargetId,
    bind_rotation: Quat,
}

/// Immutable graph provenance and the authored ancestor chain of the torso boundary.
pub(super) struct LayerPoseLibrary {
    /// Every production and action node has an original authored source.
    pub sources: BTreeMap<AnimationNodeIndex, PoseSource>,
    root: Boundary,
    spine: Boundary,
    spine_chain: Vec<Boundary>,
}

impl LayerPoseLibrary {
    /// Extract validated authored frames without assuming identity bone or armature axes.
    pub fn from_rig(joints: &[RigJoint]) -> Result<Self, String> {
        let boundary = |name: &str| -> Result<Boundary, String> {
            let mut matches = joints.iter().filter(|joint| joint.name == name);
            let joint = matches
                .next()
                .ok_or_else(|| format!("Missing layer boundary {name}"))?;
            if matches.next().is_some() || normalized(joint.bind.rotation).is_none() {
                return Err(format!("Invalid layer boundary {name}"));
            }
            Ok(Boundary {
                name: joint.name.clone(),
                target: joint.target,
                bind_rotation: joint.bind.rotation.normalize(),
            })
        };
        let root = boundary("root")?;
        let spine = boundary("spine_01")?;
        let mut cursor = joints
            .iter()
            .position(|joint| joint.target == spine.target)
            .ok_or("Missing torso ancestor chain")?;
        let mut spine_chain = Vec::new();
        for _ in 0..128 {
            let joint = joints.get(cursor).ok_or("Invalid torso ancestor index")?;
            spine_chain.push(boundary(&joint.name)?);
            match joint.parent {
                None => {
                    if joint.target != root.target {
                        return Err("Torso ancestor chain does not reach root".into());
                    }
                    spine_chain.reverse();
                    return Ok(Self {
                        sources: BTreeMap::new(),
                        root,
                        spine,
                        spine_chain,
                    });
                }
                Some(parent) if parent < cursor => cursor = parent,
                Some(_) => return Err("Torso ancestor chain is not topologically ordered".into()),
            }
        }
        Err("Torso ancestor chain exceeds its limit".into())
    }
}

/// Restore the original torso frame after all masked curves have been evaluated.
///
/// Run after `animate_targets` and before transform propagation. Both an active skin
/// and a pending replacement can share a player; every bound spine is corrected.
pub(super) fn compensate(
    assets: Res<CharacterAssets>,
    clips: Option<Res<Assets<AnimationClip>>>,
    graphs: Option<Res<Assets<AnimationGraph>>>,
    players: Query<(Entity, &AnimationPlayer, &AnimationGraphHandle), Without<AnimationPreview>>,
    bones: Query<(Entity, &Name, &AnimatedBy)>,
    parents: Query<&ChildOf>,
    mut transforms: Query<&mut Transform>,
) {
    let (Some(library), Some(clips), Some(graphs)) = (assets.pose_library.as_ref(), clips, graphs)
    else {
        return;
    };
    for (spine, name, &AnimatedBy(owner)) in &bones {
        if name.as_str() != library.spine.name {
            continue;
        }
        let Ok((_, player, graph_handle)) = players.get(owner) else {
            continue;
        };
        let Some(graph) = graphs.get(graph_handle) else {
            continue;
        };
        let Some(authored_torso) = source_torso_rotation(player, graph, &clips, library) else {
            continue;
        };
        let Ok(parent) = parents.get(spine) else {
            continue;
        };
        let mut cursor = parent.parent();
        let mut actual_parent = Quat::IDENTITY;
        let mut armature_frame = Quat::IDENTITY;
        let mut found_root = false;
        let mut complete = false;
        // Bound the walk even if an external caller supplies a malformed hierarchy.
        for _ in 0..128 {
            if cursor == owner {
                complete = true;
                break;
            }
            let Ok(transform) = transforms.get(cursor) else {
                break;
            };
            let Some(rotation) = normalized(transform.rotation) else {
                break;
            };
            let is_root = bones.get(cursor).is_ok_and(|(_, name, animated)| {
                name.as_str() == library.root.name && animated.0 == owner
            });
            actual_parent = rotation * actual_parent;
            if is_root {
                if found_root {
                    break;
                }
                found_root = true;
            } else if found_root {
                // Only ancestors above the authored root belong to this frame.
                // Root and pelvis must come from the torso action itself, not
                // from an independently playing strafe or crouch on the legs.
                armature_frame = rotation * armature_frame;
            }
            let Ok(parent) = parents.get(cursor) else {
                break;
            };
            cursor = parent.parent();
        }
        if complete
            && found_root
            && let Ok(mut transform) = transforms.get_mut(spine)
        {
            transform.rotation = corrected_spine(actual_parent, armature_frame, authored_torso);
        }
    }
}

fn source_torso_rotation(
    player: &AnimationPlayer,
    graph: &AnimationGraph,
    clips: &Assets<AnimationClip>,
    library: &LayerPoseLibrary,
) -> Option<Quat> {
    let mut blended = None;
    let mut total_weight = 0.0;
    // Bevy sorts direct root children by node index, then performs incremental
    // normalized interpolation (BasicAnimationCurveEvaluator::combine). Raw
    // Animatable::blend weights would not reproduce that evaluation order.
    for (node, source) in &library.sources {
        if source.layer != Layer::Torso {
            continue;
        }
        let Some(active) = player.animation(*node) else {
            continue;
        };
        let Some(graph_node) = graph.get(*node) else {
            continue;
        };
        let target_mask = graph
            .mask_groups
            .get(&library.spine.target)
            .copied()
            .unwrap_or(0);
        if target_mask & graph_node.mask != 0 {
            continue;
        }
        let weight = active.weight() * graph_node.weight;
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let clip = clips.get(&source.clip)?;
        let duration = clip.duration();
        if !duration.is_finite() || duration < 0.0 || !active.seek_time().is_finite() {
            return None;
        }
        let time = active.seek_time().clamp(0.0, duration);
        let time = if source.reverse {
            duration - time
        } else {
            time
        };
        let mut sampled = Quat::IDENTITY;
        for boundary in &library.spine_chain {
            let local = normalized(
                clip.sample_clamped(animated_field!(Transform::rotation), boundary.target, time)
                    .unwrap_or(boundary.bind_rotation),
            )?;
            sampled *= local;
        }
        let sampled = sampled.normalize();
        total_weight += weight;
        if !total_weight.is_finite() {
            return None;
        }
        blended = Some(match blended {
            None => sampled,
            Some(previous) => {
                <Quat as Animatable>::interpolate(&previous, &sampled, weight / total_weight)
            }
        });
    }
    blended.and_then(normalized)
}

fn normalized(rotation: Quat) -> Option<Quat> {
    (rotation.is_finite() && (rotation.length_squared() - 1.0).abs() < 0.01)
        .then(|| rotation.normalize())
}

fn corrected_spine(actual_parent: Quat, authored_frame: Quat, authored_chain: Quat) -> Quat {
    (actual_parent.normalize().inverse() * authored_frame.normalize() * authored_chain).normalize()
}
