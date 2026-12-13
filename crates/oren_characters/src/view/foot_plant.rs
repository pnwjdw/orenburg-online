//! Phase-driven flat-ground foot contact; terrain placement remains a separate system.

use super::{AnimationPreview, CharacterAssets, CharacterViewFrame, CharacterVisual};
use crate::animation::{
    ContactWindow, Definition, Layer, Role,
    locomotion::{Gait, MotionKey},
};
use bevy::{
    animation::{AnimatedBy, graph::AnimationNodeIndex},
    prelude::*,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod body_clearance;

/// A skinned part of the active model that is actually worn/visible. Wardrobe
/// items that are not worn stay in the scene hidden and must not act as soles
/// or body surface.
pub(super) fn worn(world: &World, entity: Entity) -> bool {
    world.get::<Visibility>(entity) != Some(&Visibility::Hidden)
}
mod hinge;
mod orientation;
mod sole;

mod source_pose;
mod terrain;

pub use body_clearance::BodyClearance;
pub use terrain::{
    TerrainContact, TerrainKind, TerrainMode, TerrainProbe, TerrainProbeKind, TerrainReason,
    TerrainSample,
};

#[derive(Clone, Copy)]
struct LegRig {
    thigh: Entity,
    calf: Entity,
    foot: Entity,
    ball: Entity,
}

#[derive(Clone, Copy)]
struct LegTarget {
    rig: LegRig,
    authored_ball: Vec3,
    source_ball: Vec3,
    authored_foot: Transform,
    ball: Vec3,
    rotation: Quat,
    anchor: Vec3,
    weight: f32,
    source_weight: f32,
    pose_blended: bool,
}

#[derive(Clone, Copy, Default)]
struct Anchor {
    active: bool,
    releasing: bool,
    ball: Vec3,
    rotation: Quat,
    weight: f32,
    clock: Option<ContactClock>,
}

#[derive(Clone, Copy)]
struct ContactClock {
    node: AnimationNodeIndex,
    duration: f32,
    reverse: bool,
    phase: f32,
    remaining: f32,
}
impl ContactClock {
    fn advance(&mut self, phase: f32) -> bool {
        if !phase.is_finite() {
            return true;
        }
        let difference = if self.reverse {
            self.phase - phase
        } else {
            phase - self.phase
        };
        let elapsed = if difference.abs() < 0.000001 {
            0.0
        } else {
            difference.rem_euclid(1.0)
        };
        self.phase = phase;
        self.remaining = (self.remaining - elapsed).max(0.0);
        // A large discontinuous seek relinquishes ownership instead of replaying
        // a stale contact. Ordinary wraparound has a small positive phase delta.
        elapsed > 0.5 || self.remaining <= 0.000001
    }

    fn expired(&mut self, world: &World, owner: Entity) -> bool {
        let Some(active) = world
            .get::<AnimationPlayer>(owner)
            .and_then(|player| player.animation(self.node))
        else {
            return true;
        };
        if active.is_paused() || !active.weight().is_finite() || active.weight() <= 0.00001 {
            return true;
        }
        let phase = (active.seek_time() / self.duration).rem_euclid(1.0);
        self.advance(if self.reverse {
            (1.0 - phase).rem_euclid(1.0)
        } else {
            phase
        })
    }
}

#[derive(Default)]
struct ContactInputs {
    weights: [f32; 2],
    run_contacts: [f32; 2],
    sources: BTreeMap<AnimationNodeIndex, SourceContact>,
    /// A landing that already stands on its support.
    landing: bool,
}
struct SourceContact {
    weight: f32,
    shapes: [f32; 2],
    clocks: [ContactClock; 2],
    max_separation: f32,
}
impl ContactInputs {
    fn add(
        &mut self,
        clock: ContactClock,
        weight: f32,
        contacts: [ContactWindow; 2],
        max_separation: f32,
    ) {
        let mut shapes = [0.0; 2];
        let mut clocks = [clock; 2];
        for (side, window) in contacts.into_iter().enumerate() {
            shapes[side] = window.weight(clock.phase);
            let contribution = weight * shapes[side];
            self.weights[side] += contribution;
            let progress = (clock.phase - window.start).rem_euclid(1.0);
            clocks[side].remaining = if clock.reverse {
                progress
            } else {
                window.end - window.start - progress
            };
        }
        self.sources.insert(
            clock.node,
            SourceContact {
                weight,
                shapes,
                clocks,
                max_separation,
            },
        );
    }
}

/// Measurements of a phase-selected contact, without selecting by measured foot speed.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct FootContact {
    /// Applied contact contribution; one means a fully planted foot.
    pub weight: f32,
    /// Contact contribution calculated from authored source phases.
    pub source_weight: f32,
    /// Contact-weighted centroid of source anchors; a single source keeps one fixed anchor.
    pub anchor_world: [f32; 3],
    /// Raw forward-kinematic ball position before any pose or contact correction.
    pub authored_ball_world: [f32; 3],
    /// Whole-chain authored source blend before contact anchoring; equals raw FK for one source.
    pub source_ball_world: [f32; 3],
    /// Ball position after correction, evaluated from fresh local transforms.
    pub corrected_ball_world: [f32; 3],
    /// Remaining horizontal distance from the requested contact position.
    pub horizontal_error_m: f32,
    /// The leg could not reach the request without changing bone lengths.
    pub reach_limited: bool,
}

/// Bounded contact anchors owned by a character, never by shared graph assets.
#[derive(Clone, Default, Component)]
pub struct FootPlant {
    model: Option<Entity>,
    shared_geometry: Option<[Vec3; 7]>,
    previous_root: Option<Vec3>,
    rigs: [Option<LegRig>; 2],
    anchors: BTreeMap<AnimationNodeIndex, [Anchor; 2]>,
    contacts: [FootContact; 2],
    pelvis_offset: f32,
    pelvis_shift: Vec3,
    // Reach and body clearance have separate histories; animation supplies a
    // fresh local pose every frame, so neither correction accumulates in it.
    reach_shift: Vec3,
    body_lift: f32,
    body_rig: Option<Arc<body_clearance::BodyRig>>,
    body_clearance: Option<BodyClearance>,
    // The knee hinge is stored in the calf's authored local basis, so turning
    // the owner or changing the animated ancestor pose transports it correctly.
    hinge_axes: [Option<Vec3>; 2],
    orientation: [orientation::OrientationState; 2],
    terrain: terrain::State,
    /// Source shares of the last frame per side and the planted ball's
    /// horizontal lag behind its target: a cross-fade between sources whose
    /// feet stand apart never drags a firmly planted foot faster than a release.
    shares: [BTreeMap<AnimationNodeIndex, f32>; 2],
    slides: [Vec2; 2],
}
impl FootPlant {
    /// Left and right contact diagnostics in stable order.
    pub fn contacts(&self) -> &[FootContact; 2] {
        &self.contacts
    }

    /// Sole rig builds attempted for the current model: once per model or
    /// worn-set change, never every frame (a refused rig rebuilt each frame
    /// for 17 ms dragged the showcase down to 23 fps).
    pub fn sole_builds(&self) -> u32 {
        self.terrain.builds()
    }

    /// Whether the feet of the current model are fitted to the terrain: a sole
    /// rig was built from its shoes, or from its contact sole when barefoot.
    pub fn sole_fitted(&self) -> bool {
        self.terrain.fitted()
    }

    /// Actual terrain requests and final measurements, separate from authored contact weights.
    pub fn terrain_contacts(&self) -> &[TerrainContact; 2] {
        self.terrain.contacts()
    }

    /// Downward rendered-pelvis offset in world metres; the physical owner never moves.
    pub fn pelvis_offset_m(&self) -> f32 {
        self.pelvis_offset
    }

    /// Complete rendered-pelvis displacement in world axes; the physical owner is unchanged.
    pub fn pelvis_shift_world(&self) -> [f32; 3] {
        self.pelvis_shift.to_array()
    }

    /// Magnitude of the complete rendered-pelvis displacement, including horizontal balance.
    pub fn pelvis_shift_norm_m(&self) -> f32 {
        self.pelvis_shift.length()
    }

    /// Upward visual body clearance, separate from the contact reach correction.
    pub fn body_lift_m(&self) -> f32 {
        self.body_lift
    }

    /// Actual full-surface measurements when a Roll has confirmed flat support.
    pub fn body_clearance(&self) -> Option<BodyClearance> {
        self.body_clearance
    }
}

fn descendant(world: &World, mut entity: Entity, ancestor: Entity) -> bool {
    for _ in 0..128 {
        if entity == ancestor {
            return true;
        }
        let Some(parent) = world.get::<ChildOf>(entity) else {
            return false;
        };
        entity = parent.parent();
    }
    false
}

fn rigs(world: &mut World, owner: Entity, model: Entity) -> [Option<LegRig>; 2] {
    let mut found = [None; 8];
    let names = [
        "thigh_l", "calf_l", "foot_l", "ball_l", "thigh_r", "calf_r", "foot_r", "ball_r",
    ];
    let mut query = world.query::<(Entity, &Name, &AnimatedBy)>();
    for (entity, name, animated) in query.iter(world) {
        if animated.0 != owner || !descendant(world, entity, model) {
            continue;
        }
        if let Some(index) = names
            .iter()
            .position(|candidate| *candidate == name.as_str())
        {
            found[index] = Some(entity);
        }
    }
    std::array::from_fn(|side| {
        let i = side * 4;
        let rig = LegRig {
            thigh: found[i]?,
            calf: found[i + 1]?,
            foot: found[i + 2]?,
            ball: found[i + 3]?,
        };
        for (child, parent) in [
            (rig.calf, rig.thigh),
            (rig.foot, rig.calf),
            (rig.ball, rig.foot),
        ] {
            if world.get::<ChildOf>(child)?.parent() != parent {
                return None;
            }
        }
        Some(rig)
    })
}

fn shared_contact_geometry(
    world: &World,
    owner: Entity,
    model: Option<Entity>,
    rigs: [Option<LegRig>; 2],
) -> Option<[Vec3; 7]> {
    let skin = world.get::<CharacterVisual>(owner)?.visible_skin()?;
    if !world
        .get_resource::<CharacterAssets>()?
        .skin_sources
        .contains_key(&skin)
    {
        return None;
    }
    let [Some(left), Some(right)] = rigs else {
        return None;
    };
    let mut geometry = [Vec3::ZERO; 7];
    geometry[0] = world.get::<Transform>(model?)?.scale;
    let axes = [
        left.calf, left.foot, left.ball, right.calf, right.foot, right.ball,
    ];
    for (output, joint) in geometry[1..].iter_mut().zip(axes) {
        *output = world.get::<Transform>(joint)?.translation;
    }
    geometry
        .iter()
        .all(|vector| vector.is_finite())
        .then_some(geometry)
}

pub(super) fn world_pose(world: &World, mut entity: Entity) -> Option<Transform> {
    let mut pose = Transform::IDENTITY;
    for _ in 0..128 {
        let local = *world.get::<Transform>(entity)?;
        if !local.translation.is_finite()
            || !local.rotation.is_finite()
            || (local.rotation.length_squared() - 1.0).abs() > 0.01
            || !local.scale.is_finite()
            || local.scale.min_element() <= 0.0
            || local.scale.max_element() - local.scale.min_element() > 0.0001
        {
            return None;
        }
        pose = local.mul_transform(pose);
        if let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
        } else {
            pose.rotation = pose.rotation.normalize();
            return Some(pose);
        }
    }
    None
}

fn hinge_axis(world: &World, rig: LegRig, previous: Option<Vec3>) -> Option<Vec3> {
    let hip = world_pose(world, rig.thigh)?;
    let knee = world_pose(world, rig.calf)?;
    let ankle = world_pose(world, rig.foot)?;
    let ball = world_pose(world, rig.ball)?;
    let upper = knee.translation - hip.translation;
    let lower = ankle.translation - knee.translation;
    let normal = upper.cross(lower);
    let previous = previous.and_then(Vec3::try_normalize);
    // A source bend below about three degrees is a poor hinge measurement.
    // A tiny authored hyperextension must not reverse a deeply bent IK knee.
    // This conditions the plane estimate; it never changes reach or contact.
    let measured = (normal.length_squared()
        > upper.length_squared() * lower.length_squared() * 0.0025)
        .then(|| normal.try_normalize())
        .flatten()
        .map(|normal| knee.rotation.inverse() * normal);
    if let Some(mut axis) = measured {
        if previous.is_some_and(|previous| previous.dot(axis) < 0.0) {
            axis = -axis;
        }
        return axis.try_normalize();
    }
    previous.or_else(|| {
        // At a first nearly straight pose there is no history yet. The authored
        // toe direction supplies the forward side in this rig's actual basis.
        let normal = (ball.translation - ankle.translation)
            .cross(ankle.translation - hip.translation)
            .try_normalize()?;
        (knee.rotation.inverse() * normal).try_normalize()
    })
}

fn source_inputs(world: &World, owner: Entity) -> ContactInputs {
    let (Some(assets), Some(definition), Some(player)) = (
        world.get_resource::<CharacterAssets>(),
        world.get_resource::<Definition>(),
        world.get::<AnimationPlayer>(owner),
    ) else {
        return ContactInputs::default();
    };
    let mut inputs = ContactInputs::default();
    let mut total = 0.0;
    for (key, motion) in &assets.motions {
        let MotionKey::Directional { gait, sector } = key else {
            continue;
        };
        let Some(active) = player.animation(motion.nodes[Layer::Legs as usize]) else {
            continue;
        };
        let weight = active.weight();
        if active.is_paused() || !weight.is_finite() || weight <= 0.0 || motion.duration <= 0.0 {
            continue;
        }
        let Some(binding) = definition.binding(motion.role) else {
            continue;
        };
        let Some(contacts) = binding.contacts else {
            continue;
        };
        let Some(direction) = definition
            .directions
            .iter()
            .find(|direction| direction.gait == *gait && direction.sector == *sector)
        else {
            continue;
        };
        let phase = (active.seek_time() / motion.duration).rem_euclid(1.0);
        let phase = if direction.reverse {
            (1.0 - phase).rem_euclid(1.0)
        } else {
            phase
        };
        inputs.add(
            ContactClock {
                node: motion.nodes[Layer::Legs as usize],
                duration: motion.duration,
                reverse: direction.reverse,
                phase,
                remaining: 0.0,
            },
            weight,
            contacts,
            if *gait == Gait::Crouch {
                MAX_CROUCH_ANCHOR_SEPARATION_M
            } else {
                f32::INFINITY
            },
        );
        if motion.role == Role::Run && binding.clip == "Jog_Fwd_Loop" && !direction.reverse {
            for (out, window) in inputs.run_contacts.iter_mut().zip(contacts) {
                let contact = terrain::stance_contribution(window.weight(phase));
                *out += contact * weight;
            }
        }
        total += weight;
    }
    for ((name, layer), node) in &assets.layer_clips {
        if *layer != Layer::Legs {
            continue;
        }
        let (Some(active), Some(duration), Some(contacts)) = (
            player.animation(*node),
            assets.clip_duration(name),
            definition
                .bindings
                .iter()
                .find(|binding| binding.clip == *name)
                .and_then(|binding| binding.contacts),
        ) else {
            continue;
        };
        let weight = active.weight();
        if active.is_paused()
            || !weight.is_finite()
            || weight <= 0.0
            || !duration.is_finite()
            || duration <= 0.0
        {
            continue;
        }
        let phase = (active.seek_time() / duration).rem_euclid(1.0);
        inputs.add(
            ContactClock {
                node: *node,
                duration,
                reverse: false,
                phase,
                remaining: 0.0,
            },
            weight,
            contacts,
            f32::INFINITY,
        );
        total += weight;
    }
    // Tiny residual idle weights must not weaken an otherwise full stance; nor
    // may the fading in-air pose of a landing that already stands on its
    // support (it diluted the planted foot to 0.5 and let it slide at
    // 0.7 m/s under a walking body).
    let landing = world
        .get::<super::CharacterPlayback>(owner)
        .is_some_and(|playback| playback.air().role() == Some(Role::JumpLand));
    inputs.landing = landing;
    if total > 0.98 || (landing && total > 0.05) {
        for weight in &mut inputs.weights {
            *weight /= total;
        }
        for weight in &mut inputs.run_contacts {
            *weight /= total;
        }
    }
    inputs.weights = inputs.weights.map(|value| value.clamp(0.0, 1.0));
    inputs.run_contacts = inputs.run_contacts.map(|value| value.clamp(0.0, 1.0));
    inputs
}

struct PoseInputs<'a> {
    sources: [Option<Vec<source_pose::WeightedSource>>; 2],
    requests: Option<&'a mut [Option<orientation::RotationRequest>; 2]>,
}

fn pose_targets(
    world: &World,
    owner: Entity,
    state: &mut FootPlant,
    inputs: &ContactInputs,
    eligible: bool,
    dt: f32,
    poses: PoseInputs<'_>,
) -> [Option<LegTarget>; 2] {
    let PoseInputs {
        sources: source_poses,
        mut requests,
    } = poses;
    let mut live = BTreeSet::new();
    let owner_rotation = world_pose(world, owner).map_or(Quat::IDENTITY, |pose| pose.rotation);
    let angular_speed = world
        .get_resource::<Definition>()
        .map_or(20.0, |definition| {
            definition.foot_contact_angular_speed_radians_per_second
        });
    let result = source_poses
        .into_iter()
        .enumerate()
        .map(|(side, poses)| {
            let rig = state.rigs[side]?;
            let ball = world_pose(world, rig.ball)?;
            let foot = world_pose(world, rig.foot)?;
            let raw = source_pose::SourceGoal {
                ball: ball.translation,
                rotation: foot.rotation,
            };
            // An externally posed rig may not expose clip assets. Its current FK is
            // still usable for contact; complete production graphs sample each source.
            let mut sources = poses.unwrap_or_else(|| {
                inputs
                    .sources
                    .iter()
                    .map(|(&node, source)| source_pose::WeightedSource {
                        node,
                        weight: source.weight,
                        pose: raw,
                    })
                    .collect()
            });
            let sum = sources.iter().map(|source| source.weight).sum::<f32>();
            if sum.is_finite() && sum > 0.0 {
                for source in &mut sources {
                    source.weight /= sum;
                }
            } else {
                sources.clear();
            }
            let pose_blended = sources.len() > 1;
            if sources.len() == 1 {
                sources[0].pose = raw;
            }
            let original = source_pose::blend_ball(&sources).unwrap_or(raw.ball);
            let mut rotation_contacts = Vec::new();
            let mut weight = 0.0;
            let mut desired_weight = 0.0;
            let mut centroid = Vec3::ZERO;
            let mut releasing = false;
            for source in &mut sources {
                live.insert(source.node);
                let contact = inputs.sources.get(&source.node);
                let desired = if eligible {
                    contact.map_or(0.0, |contact| contact.shapes[side])
                } else {
                    0.0
                };
                desired_weight += source.weight * desired;
                if !state.anchors.contains_key(&source.node) && source.weight * desired < 0.2 {
                    continue;
                }
                // Only contact-capable production nodes can acquire ownership: the
                // validated definition has 32 directional nodes and 7 such overrides.
                let anchor = &mut state.anchors.entry(source.node).or_default()[side];
                if !anchor.active && eligible && source.weight * desired >= 0.2 {
                    *anchor = Anchor {
                        active: true,
                        releasing: false,
                        ball: source.pose.ball,
                        rotation: source.pose.rotation,
                        weight: desired,
                        clock: contact.map(|contact| contact.clocks[side]),
                    };
                }
                let expired = anchor.active
                    && !anchor.releasing
                    && anchor
                        .clock
                        .as_mut()
                        .is_none_or(|clock| clock.expired(world, owner));
                let separation = Vec2::new(
                    anchor.ball.x - source.pose.ball.x,
                    anchor.ball.z - source.pose.ball.z,
                )
                .length();
                let overextended =
                    contact.is_some_and(|contact| separation > contact.max_separation);
                if anchor.active && (!eligible || desired <= 0.05 || expired || overextended) {
                    anchor.releasing = true;
                }
                let fade = release_step(dt, separation);
                let contribution = if !anchor.active {
                    0.0
                } else if anchor.releasing {
                    (anchor.weight - fade).max(0.0)
                } else {
                    // Authored fades are measured in source cycles. At a fast
                    // clock they can end in a frame, so the same temporal release
                    // bound applies before as well as after ownership expires.
                    desired.max((anchor.weight - fade).max(0.0))
                };
                anchor.weight = contribution;
                if contribution <= 0.00001 {
                    anchor.active = false;
                }
                if contribution > 0.0 {
                    releasing |= anchor.releasing;
                    let amount = source.weight * contribution;
                    rotation_contacts.push(orientation::ContactRotation {
                        source: source.pose.rotation,
                        anchor: anchor.rotation,
                        weight: amount,
                    });
                    centroid += anchor.ball * amount;
                    weight += amount;
                    source.pose.ball = source.pose.ball.lerp(
                        Vec3::new(anchor.ball.x, source.pose.ball.y, anchor.ball.z),
                        contribution,
                    );
                }
            }
            let target = source_pose::blend_ball(&sources).unwrap_or(raw.ball);
            // Limit the change caused by blending clips, especially when stopping
            // on a slope. Clamping the swing itself would drag the foot behind.
            let limit = MAX_RELEASE_SPEED_MPS * dt;
            let flat = |point: Vec3| Vec2::new(point.x, point.z);
            let previous = state.slides[side];
            // The share-caused motion of a firmly planted ball this frame.
            let protect = weight >= 0.5 || releasing || previous != Vec2::ZERO;
            let shift: Vec2 = if protect && !state.shares[side].is_empty() {
                sources
                    .iter()
                    .map(|source| {
                        let before = state.shares[side].get(&source.node).copied().unwrap_or(0.0);
                        (flat(source.pose.ball) - flat(target)) * (source.weight - before)
                    })
                    .sum()
            } else {
                Vec2::ZERO
            };
            // That motion plus the lag's return, together at most `limit`.
            let slide = previous + (shift - previous).clamp_length_max(limit) - shift;
            state.shares[side] = sources
                .iter()
                .map(|source| (source.node, source.weight))
                .collect();
            let corrected = Vec3::new(target.x + slide.x, target.y, target.z + slide.y);
            state.slides[side] = slide;
            // Position follows complete source chains. Rotation keeps the
            // authored graph's pose and adds only physical contact correction;
            // averaging full world quaternions again can cross the PI cut.
            if let Some(requests) = requests.as_deref_mut() {
                requests[side] =
                    orientation::request(raw.rotation, owner_rotation, &rotation_contacts);
            }
            let rotation = state.orientation[side].update(
                raw.rotation,
                owner_rotation,
                &rotation_contacts,
                dt,
                angular_speed,
            );
            Some(LegTarget {
                rig,
                authored_ball: ball.translation,
                source_ball: original,
                authored_foot: foot,
                ball: corrected,
                rotation,
                anchor: if weight > 0.0 {
                    centroid / weight
                } else {
                    original
                },
                weight,
                source_weight: desired_weight,
                pose_blended,
            })
        })
        .collect::<Vec<_>>();
    state
        .anchors
        .retain(|node, anchors| live.contains(node) && anchors.iter().any(|anchor| anchor.active));
    [result[0], result[1]]
}

/// Fastest a releasing contact may move the foot away from its anchor.
// A short crouch stance can begin while the capsule still brakes from a
// sprint. Release it as the authored foot travels past the crouch step's
// support range, before the trailing anchor pulls the pelvis down.
const MAX_CROUCH_ANCHOR_SEPARATION_M: f32 = 0.30;
const MAX_RELEASE_SPEED_MPS: f32 = 2.5;

/// Contact weight a release may drop in one frame. Releases take at least
/// 0.08 s, and the held offset (weight × anchor separation) may change by at
/// most [`MAX_RELEASE_SPEED_MPS`]·dt per frame: an anchor the swing foot has
/// left far behind (sprint → crouch, 2 m at 0.117 weight) used to let go in a
/// single frame and snap the ball 0.23 m.
fn release_step(dt: f32, separation: f32) -> f32 {
    let temporal = dt / 0.08;
    if separation <= f32::EPSILON {
        return temporal;
    }
    temporal.min(MAX_RELEASE_SPEED_MPS * dt / separation)
}

fn shared_pelvis(world: &World, targets: &[Option<LegTarget>; 2]) -> Option<Entity> {
    let parent = world.get::<ChildOf>(targets[0]?.rig.thigh)?.parent();
    (world.get::<ChildOf>(targets[1]?.rig.thigh)?.parent() == parent
        && world.get::<Name>(parent)?.as_str() == "pelvis")
        .then_some(parent)
}

#[derive(Clone, Copy)]
struct ReachBall {
    center: Vec3,
    radius: f32,
}
impl ReachBall {
    fn contains(self, point: Vec3) -> bool {
        point.distance(self.center) <= self.radius + 0.000001
    }

    fn project(self, point: Vec3) -> Vec3 {
        self.center + (point - self.center).clamp_length_max(self.radius)
    }
}

fn required_drop(world: &World, target: &LegTarget) -> Option<(f32, f32, ReachBall)> {
    let hip = world_pose(world, target.rig.thigh)?.translation;
    let knee = world_pose(world, target.rig.calf)?.translation;
    let ball_offset = world.get::<Transform>(target.rig.ball)?.translation;
    let need = required_reach(
        ReachGeometry {
            hip,
            knee,
            authored_foot: target.authored_foot,
            ball_offset,
        },
        target.ball,
        target.rotation,
        target.weight > 0.0 || target.pose_blended,
    )?;
    Some((need.drop, need.length, need.ball))
}

/// Immutable geometry for a reach request; the ankle is the authored endpoint,
/// not the result of an earlier trial. No contact or pelvis history is read here.
#[derive(Clone, Copy)]
struct ReachGeometry {
    hip: Vec3,
    knee: Vec3,
    authored_foot: Transform,
    ball_offset: Vec3,
}

#[derive(Clone, Copy)]
struct ReachNeed {
    drop: f32,
    length: f32,
    ball: ReachBall,
}

fn required_reach(
    geometry: ReachGeometry,
    target_ball: Vec3,
    target_rotation: Quat,
    active: bool,
) -> Option<ReachNeed> {
    let ReachGeometry {
        hip,
        knee,
        authored_foot,
        ball_offset,
    } = geometry;
    let length = hip.distance(knee) + knee.distance(authored_foot.translation);
    if !length.is_finite() || length < 0.00001 {
        return None;
    }
    let ankle = target_ball - target_rotation * (authored_foot.scale * ball_offset);
    let horizontal = Vec2::new(hip.x - ankle.x, hip.z - ankle.z).length_squared();
    // A small bend reserve avoids the straight-leg singularity and round-off at reach.
    let reach = length * if active { 0.999 } else { 1.0 };
    let vertical = (reach * reach - horizontal).max(0.0).sqrt();
    let drop = if active {
        (hip.y - ankle.y - vertical).max(0.0)
    } else {
        0.0
    };
    Some(ReachNeed {
        drop,
        length,
        ball: ReachBall {
            center: ankle - hip,
            radius: reach,
        },
    })
}

fn common_reach_offset(preferred: Vec3, legs: [ReachBall; 2], maximum: f32) -> Vec3 {
    let constraints = [
        legs[0],
        legs[1],
        ReachBall {
            center: Vec3::ZERO,
            radius: maximum,
        },
    ];
    // Dykstra projections find the closest common displacement to the bounded
    // recovery position. Each convex ball expresses an actual geometric limit.
    // Iteration is bounded; if their intersection is empty the IK solver still
    // reports its reach limit rather than stretching a bone or moving the owner.
    let mut corrections = [Vec3::ZERO; 3];
    let mut point = preferred.clamp_length_max(maximum);
    for _ in 0..96 {
        let previous = point;
        for (constraint, correction) in constraints.into_iter().zip(&mut corrections) {
            let trial = point + *correction;
            point = constraint.project(trial);
            *correction = trial - point;
        }
        if point.distance_squared(previous) < 0.0000000001
            && constraints
                .iter()
                .all(|constraint| constraint.contains(point))
        {
            break;
        }
    }
    point.clamp_length_max(maximum)
}

fn recover_offset(previous: Vec3, target: Vec3, maximum_step: f32) -> Vec3 {
    previous + (target - previous).clamp_length_max(maximum_step)
}

#[derive(Clone, Copy)]
struct PelvisPrior {
    offset: f32,
    shift: Vec3,
}

#[derive(Clone, Copy)]
struct PelvisChoice {
    offset: f32,
    shift: Vec3,
}

/// Select a candidate without advancing or mutating the retained pelvis state.
/// Every trial must use the same prior; only the selected choice is committed.
fn choose_pelvis(prior: PelvisPrior, needs: [ReachNeed; 2], dt: f32) -> PelvisChoice {
    let required = needs[0].drop.max(needs[1].drop);
    let length = needs[0].length.min(needs[1].length);
    let constraints = [needs[0].ball, needs[1].ball];
    let maximum = 0.15_f32.min(length * 0.2);
    let vertical = Vec3::NEG_Y * required;
    let vertical_feasible = required <= maximum
        && constraints
            .iter()
            .all(|constraint| constraint.contains(vertical));
    let recovery_step = dt * length * 0.5;
    let legacy = Vec3::NEG_Y * required.max((prior.offset - recovery_step).max(0.0));
    let shift = if vertical_feasible
        && prior.shift.x.abs() + prior.shift.z.abs() < 0.000001
        && constraints
            .iter()
            .all(|constraint| constraint.contains(legacy))
    {
        // Preserve the established single-source vertical correction exactly.
        legacy
    } else {
        let preferred = recover_offset(
            prior.shift,
            if vertical_feasible {
                vertical
            } else {
                Vec3::ZERO
            },
            recovery_step,
        );
        common_reach_offset(preferred, constraints, maximum)
    };
    let shift = shift.clamp_length_max(maximum);
    let offset = (-shift.y).max(0.0);
    if shift.length() <= 0.000001 {
        return PelvisChoice {
            offset: 0.0,
            shift: Vec3::ZERO,
        };
    }
    PelvisChoice { offset, shift }
}

fn compensate_pelvis(
    world: &mut World,
    state: &mut FootPlant,
    targets: &[Option<LegTarget>; 2],
    dt: f32,
) -> f32 {
    let setup = || {
        let pelvis = shared_pelvis(world, targets)?;
        let parent = world_pose(world, world.get::<ChildOf>(pelvis)?.parent())?;
        let left = required_drop(world, &targets[0]?)?;
        let right = required_drop(world, &targets[1]?)?;
        Some((
            pelvis,
            parent,
            [left, right].map(|(drop, length, ball)| ReachNeed { drop, length, ball }),
        ))
    };
    let Some((pelvis, parent, needs)) = setup() else {
        state.pelvis_offset = 0.0;
        state.pelvis_shift = Vec3::ZERO;
        return 0.0;
    };
    // This bounded visual correction provides reach on flat authored contacts.
    // It does not query terrain or alter the capsule, model root or owner position.
    let choice = choose_pelvis(
        PelvisPrior {
            offset: state.pelvis_offset,
            shift: state.pelvis_shift,
        },
        needs,
        dt,
    );
    state.pelvis_shift = choice.shift;
    state.pelvis_offset = choice.offset;
    if state.pelvis_shift.length() <= 0.000001 {
        state.pelvis_offset = 0.0;
        state.pelvis_shift = Vec3::ZERO;
        return 0.0;
    }
    let local_delta = parent.rotation.inverse() * state.pelvis_shift / parent.scale;
    if let Some(mut transform) = world.get_mut::<Transform>(pelvis) {
        transform.translation += local_delta;
    }
    state.pelvis_shift.length()
}

fn body_lift_limits(
    world: &World,
    targets: &[Option<LegTarget>; 2],
    preserve_feet: bool,
) -> Option<(f32, f32)> {
    let mut shortest = f32::INFINITY;
    let mut limit = f32::INFINITY;
    for target in targets {
        let target = target.as_ref()?;
        let hip = world_pose(world, target.rig.thigh)?.translation;
        let knee = world_pose(world, target.rig.calf)?.translation;
        let ankle = world_pose(world, target.rig.foot)?;
        let length = hip.distance(knee) + knee.distance(ankle.translation);
        if !length.is_finite() || length < 0.00001 {
            return None;
        }
        shortest = shortest.min(length);
        if preserve_feet {
            let ball = world.get::<Transform>(target.rig.ball)?.translation;
            let requested = target.ball - target.rotation * (ankle.scale * ball);
            let delta = requested - hip;
            let radius = length * 0.999;
            let vertical = (radius * radius - delta.x * delta.x - delta.z * delta.z)
                .max(0.0)
                .sqrt();
            limit = limit.min((delta.y + vertical).max(0.0));
        }
    }
    Some((shortest, limit))
}

/// Apply phase-selected contacts after authored poses, before global transform propagation.
pub(super) fn correct(world: &mut World) {
    let dt = world
        .get_resource::<Time>()
        .map_or(1.0 / 60.0, Time::delta_secs)
        .clamp(0.0, 0.1);
    let idle = world
        .get_resource::<Definition>()
        .map_or(0.12, |definition| definition.idle_speed_mps);
    let hinge_speed = world
        .get_resource::<Definition>()
        .map_or(20.0, |definition| {
            definition.knee_hinge_angular_speed_radians_per_second
        });
    let owners: Vec<_> = world
        .query::<(Entity, &CharacterVisual, &Transform)>()
        .iter(world)
        .map(|(entity, visual, transform)| {
            (
                entity,
                visual.id(),
                visual.active_model,
                transform.translation,
            )
        })
        .collect();
    for (owner, id, model, root_position) in owners {
        let seated = world
            .get_resource::<super::CharacterSeatFrame>()
            .is_some_and(|seats| seats.0.contains_key(&id));
        if seated
            || model.is_some_and(|model| world.get::<super::supplied::NativeModel>(model).is_some())
        {
            world.entity_mut(owner).remove::<FootPlant>();
            continue;
        }
        let mut state = world.get::<FootPlant>(owner).cloned().unwrap_or_default();
        state.pelvis_shift = state.reach_shift;
        state.pelvis_offset = (-state.reach_shift.y).max(0.0);
        let snapshot = world
            .get_resource::<CharacterViewFrame>()
            .and_then(|frame| {
                frame
                    .0
                    .iter()
                    .find(|snapshot| snapshot.identity.entity == id)
            });
        let physically_grounded = snapshot.is_some_and(|snapshot| snapshot.grounded);
        let physically_airborne = snapshot.is_some_and(|snapshot| !snapshot.grounded);
        let support = snapshot.and_then(|snapshot| snapshot.ground_support);
        // A landing that already stands on its support plants its feet: with
        // the plant off for the whole landing clip, the feet slid along the
        // ground at the body's speed (1.5 m/s) after every jump onto or off
        // something.
        let grounded = physically_grounded
            && world
                .get::<super::CharacterPlayback>(owner)
                .is_none_or(|playback| {
                    playback
                        .air()
                        .role()
                        .is_none_or(|role| role == Role::JumpLand)
                });
        let moving = snapshot.is_some_and(|snapshot| {
            Vec2::new(snapshot.velocity[0], snapshot.velocity[2]).length() > idle
        });
        let preview = world.get::<AnimationPreview>(owner).is_some();
        let rolling = world
            .get::<super::CharacterPlayback>(owner)
            .is_some_and(|playback| {
                playback
                    .weights()
                    .get(&MotionKey::Stationary(Role::Roll))
                    .is_some_and(|weight| *weight > 0.00001)
            });
        let teleported = state
            .previous_root
            .is_some_and(|previous| previous.distance(root_position) > 1.0);
        let model_changed = state.model != model;
        let previous_geometry = state.shared_geometry;
        if model_changed || state.rigs.iter().any(Option::is_none) {
            state.rigs = model.map_or([None; 2], |model| rigs(world, owner, model));
            state.shared_geometry = shared_contact_geometry(world, owner, model, state.rigs);
        }
        if model_changed || teleported || preview {
            // The outgoing contact shares and slide tail are world-space
            // histories on the animation owner. A verified sibling rig can
            // finish the same bounded release in the air with its own bones.
            let same_airborne_rig = model_changed
                && physically_airborne
                && !teleported
                && !preview
                && previous_geometry
                    .zip(state.shared_geometry)
                    .is_some_and(|(old, new)| {
                        old.into_iter()
                            .zip(new)
                            .all(|(before, after)| before.distance_squared(after) <= 1e-6)
                    });
            if !same_airborne_rig {
                state.anchors.clear();
                state.shares = Default::default();
                state.slides = [Vec2::ZERO; 2];
            }
            state.pelvis_offset = 0.0;
            state.pelvis_shift = Vec3::ZERO;
            state.reach_shift = Vec3::ZERO;
            state.hinge_axes = [None; 2];
            state.orientation = [orientation::OrientationState::default(); 2];
            state.terrain = terrain::State::default();
        }
        if teleported || preview {
            state.body_lift = 0.0;
            state.body_clearance = None;
        }
        if model_changed {
            state.body_rig = None;
        }
        state.model = model;
        state.previous_root = Some(root_position);
        state.contacts = [FootContact::default(); 2];
        if !preview {
            for (side, rig) in state.rigs.into_iter().enumerate() {
                let previous = state.hinge_axes[side];
                state.hinge_axes[side] = rig.and_then(|rig| {
                    let desired = hinge_axis(world, rig, previous);
                    hinge::advance(previous, desired, dt, hinge_speed)
                });
            }
        }
        let inputs = if !preview {
            source_inputs(world, owner)
        } else {
            ContactInputs::default()
        };
        // Both world targets are captured before lowering their shared parent.
        let source_poses = if preview {
            [None, None]
        } else {
            source_pose::sources(world, owner, state.rigs)
        };
        let orientation_prior = state.orientation;
        let mut rotation_requests = [None; 2];
        let mut targets = pose_targets(
            world,
            owner,
            &mut state,
            &inputs,
            grounded && moving && !preview,
            dt,
            PoseInputs {
                sources: source_poses,
                requests: Some(&mut rotation_requests),
            },
        );
        let terrain_applied = terrain::correct(
            world,
            &mut state,
            &mut targets,
            terrain::Context {
                owner,
                model,
                grounded,
                moving,
                rolling,
                preview,
                dt,
                orientation_prior,
                rotation_requests,
                support,
                run_contacts: inputs.run_contacts,
            },
        );
        let pelvis_offset = if terrain_applied {
            state.pelvis_shift.length()
        } else {
            compensate_pelvis(world, &mut state, &targets, dt)
        };
        state.reach_shift = state.pelvis_shift;
        for (side, target) in targets.into_iter().enumerate() {
            let Some(target) = target else {
                continue;
            };
            // Preserve the swing foot's authored world pose while the pelvis recovers.
            let limited = if terrain_applied {
                state.contacts[side].reach_limited
            } else {
                (target.weight > 0.0 || pelvis_offset > 0.0 || target.pose_blended)
                    && apply_leg(
                        world,
                        target.rig,
                        target.ball,
                        target.rotation,
                        state.hinge_axes[side],
                    )
            };
            let corrected = world_pose(world, target.rig.ball)
                .map_or(target.authored_ball, |pose| pose.translation);
            state.contacts[side] = FootContact {
                weight: target.weight,
                source_weight: target.source_weight,
                anchor_world: target.anchor.to_array(),
                authored_ball_world: target.authored_ball.to_array(),
                source_ball_world: target.source_ball.to_array(),
                corrected_ball_world: corrected.to_array(),
                horizontal_error_m: Vec2::new(
                    corrected.x - target.ball.x,
                    corrected.z - target.ball.z,
                )
                .length(),
                reach_limited: limited,
            };
        }
        if !preview {
            let contacts_free = state
                .contacts
                .iter()
                .all(|contact| contact.weight <= 0.00001);
            let preserve_feet = physically_grounded && (!rolling || !contacts_free);
            let (length, extra_limit) =
                body_lift_limits(world, &targets, preserve_feet).unwrap_or((0.0, 0.0));
            let pelvis = shared_pelvis(world, &targets);
            body_clearance::apply(
                world,
                &mut state,
                body_clearance::Context {
                    model,
                    pelvis,
                    support,
                    grounded: physically_grounded,
                    rolling,
                    contacts_free,
                    maximum: 0.15_f32.min(length * 0.2),
                    extra_limit,
                    recovery_step: dt * length * 0.5,
                },
            );
            for (side, target) in targets.into_iter().enumerate() {
                let Some(target) = target else {
                    continue;
                };
                if preserve_feet && state.body_lift > 0.0 {
                    state.contacts[side].reach_limited |= apply_leg(
                        world,
                        target.rig,
                        target.ball,
                        target.rotation,
                        state.hinge_axes[side],
                    );
                }
                let corrected = world_pose(world, target.rig.ball)
                    .map_or(target.authored_ball, |pose| pose.translation);
                state.contacts[side].corrected_ball_world = corrected.to_array();
                state.contacts[side].horizontal_error_m =
                    Vec2::new(corrected.x - target.ball.x, corrected.z - target.ball.z).length();
            }
            body_clearance::finish(world, &mut state);
        }
        terrain::finish(world, &mut state);
        if let Some(mut existing) = world.get_mut::<FootPlant>(owner) {
            *existing = state;
        } else {
            world.entity_mut(owner).insert(state);
        }
    }
}

pub(super) fn leg_rotation_arc(from: Vec3, to: Vec3) -> Quat {
    let dot = from.dot(to);
    if dot > 1.0 - 2.0 * f32::EPSILON {
        // The generic arc treats these directions as identical. Here their
        // small cross product still represents measurable foot displacement;
        // 1 + dot is near two, so normalization is well-conditioned.
        let cross = from.cross(to);
        Quat::from_xyzw(cross.x, cross.y, cross.z, 1.0 + dot).normalize()
    } else {
        // Keep the established policy for every other arc, including 180°.
        Quat::from_rotation_arc(from, to)
    }
}

/// Snapshot of the fresh pre-IK chain. Candidate solves can copy this value and
/// translate all three joints together without accumulating earlier IK results.
#[derive(Clone, Copy)]
struct LegPose {
    hip: Transform,
    knee: Transform,
    ankle: Transform,
    parent_rotation: Quat,
    ball_offset: Vec3,
}

#[derive(Clone, Copy)]
struct LegRotations {
    local: [Quat; 3],
    limited: bool,
}

fn capture_leg_pose(world: &World, rig: LegRig) -> Option<LegPose> {
    let hip = world_pose(world, rig.thigh)?;
    let knee = world_pose(world, rig.calf)?;
    let ankle = world_pose(world, rig.foot)?;
    let parent = world_pose(world, world.get::<ChildOf>(rig.thigh)?.parent())?;
    let ball = world.get::<Transform>(rig.ball)?;
    Some(LegPose {
        hip,
        knee,
        ankle,
        parent_rotation: parent.rotation,
        ball_offset: ball.translation,
    })
}

/// Pure IK arithmetic. The caller supplies the world hinge explicitly, so a
/// trial never rotates a stored calf-local axis through an already corrected calf.
fn solve_leg_pose(
    pose: LegPose,
    target_ball: Vec3,
    target_rotation: Quat,
    hinge_world: Option<Vec3>,
) -> Option<LegRotations> {
    let LegPose {
        hip,
        knee,
        ankle,
        parent_rotation,
        ball_offset,
    } = pose;
    if !target_ball.is_finite()
        || !target_rotation.is_finite()
        || (target_rotation.length_squared() - 1.0).abs() > 0.01
    {
        return None;
    }
    let target_rotation = target_rotation.normalize();
    let target_ankle = target_ball - target_rotation * (ankle.scale * ball_offset);
    let solution = solve_two_bone(
        hip.translation,
        knee.translation,
        ankle.translation,
        target_ankle,
        hip.rotation * Vec3::Z,
        hinge_world,
    )?;
    let hip_delta = leg_rotation_arc(
        (knee.translation - hip.translation).normalize(),
        (solution.knee - hip.translation).normalize(),
    );
    let knee_delta = leg_rotation_arc(
        (hip_delta * (ankle.translation - knee.translation)).normalize(),
        (solution.ankle - solution.knee).normalize(),
    );
    let hip_rotation = (hip_delta * hip.rotation).normalize();
    let knee_rotation = (knee_delta * hip_delta * knee.rotation).normalize();
    let rotations = [
        (parent_rotation.inverse() * hip_rotation).normalize(),
        (hip_rotation.inverse() * knee_rotation).normalize(),
        (knee_rotation.inverse() * target_rotation).normalize(),
    ];
    if rotations.iter().any(|rotation| !rotation.is_finite()) {
        return None;
    }
    Some(LegRotations {
        local: rotations,
        limited: solution.limited,
    })
}

fn write_leg_rotations(world: &mut World, rig: LegRig, rotations: LegRotations) {
    for (entity, rotation) in [rig.thigh, rig.calf, rig.foot]
        .into_iter()
        .zip(rotations.local)
    {
        if let Some(mut transform) = world.get_mut::<Transform>(entity) {
            transform.rotation = rotation;
        }
    }
}

fn apply_leg(
    world: &mut World,
    rig: LegRig,
    target_ball: Vec3,
    target_rotation: Quat,
    hinge_axis: Option<Vec3>,
) -> bool {
    let Some(pose) = capture_leg_pose(world, rig) else {
        return true;
    };
    // Preserve the existing wrapper semantics, including the second body-lift
    // application: its local axis is transported by this call's current calf.
    let hinge_world = hinge_axis.map(|axis| pose.knee.rotation * axis);
    let Some(rotations) = solve_leg_pose(pose, target_ball, target_rotation, hinge_world) else {
        return true;
    };
    write_leg_rotations(world, rig, rotations);
    rotations.limited
}

pub(super) struct LegSolution {
    pub(super) knee: Vec3,
    pub(super) ankle: Vec3,
    limited: bool,
}

pub(super) fn solve_two_bone(
    hip: Vec3,
    knee: Vec3,
    ankle: Vec3,
    target: Vec3,
    fallback_bend: Vec3,
    hinge_axis: Option<Vec3>,
) -> Option<LegSolution> {
    if [hip, knee, ankle, target, fallback_bend]
        .into_iter()
        .any(|point| !point.is_finite())
    {
        return None;
    }
    let upper = knee - hip;
    let lower = ankle - knee;
    let a = upper.length();
    let b = lower.length();
    if !a.is_finite() || !b.is_finite() || a < 0.00001 || b < 0.00001 {
        return None;
    }
    let requested = target - hip;
    let requested_distance = requested.length();
    if !requested_distance.is_finite() {
        return None;
    }
    let direction = requested
        .try_normalize()
        .or_else(|| (ankle - hip).try_normalize())
        .unwrap_or(Vec3::NEG_Y);
    // Keep a tiny bend at singular reach limits; never stretch either bone.
    let margin = ((a + b) * 0.00001).min(a.min(b) * 0.25);
    let distance = requested_distance.clamp((a - b).abs() + margin, a + b - margin);
    let project = |value: Vec3| value - direction * value.dot(direction);
    // Retain the authored bend plane. Projecting the upper bone onto the new
    // target direction would invert the knee when that direction crosses its ray.
    let normal = hinge_axis
        .filter(|axis| axis.is_finite())
        .and_then(Vec3::try_normalize)
        .unwrap_or_else(|| upper.cross(lower));
    let authored_bend = (normal.length_squared() > a * a * b * b * 0.00000001)
        .then(|| direction.cross(normal).try_normalize())
        .flatten();
    let bend = authored_bend
        .or_else(|| project(fallback_bend).try_normalize())
        .or_else(|| project(Vec3::X).try_normalize())
        .or_else(|| project(Vec3::Z).try_normalize())?;
    let along = (a * a + distance * distance - b * b) / (2.0 * distance);
    let height = (a * a - along * along).max(0.0).sqrt();
    Some(LegSolution {
        knee: hip + direction * along + bend * height,
        ankle: hip + direction * distance,
        limited: (distance - requested_distance).abs() > margin * 0.5,
    })
}
