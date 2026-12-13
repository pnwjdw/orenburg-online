//! Terrain candidates keep authored goals and frame history separate.

use super::{
    FootPlant, LegTarget, PelvisPrior, leg_rotation_arc, orientation,
    sole::{SoleFoot, SoleFrame, SoleProvenance, SoleRig},
    world_pose,
};
use crate::{
    animation::{Definition, Layer, Role, locomotion::MotionKey, terrain::TerrainConfig},
    view::{
        CharacterAssets, CharacterPlayback, CharacterVisual, SurfaceBlockReason, SurfaceQuery,
        SurfaceScene,
    },
};
use bevy::prelude::*;
use oren_shared::{GroundSupport, SurfaceKey, SurfaceSampleStamp};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

mod kinematics;
mod probes;

use kinematics::{Candidate, Goal, Kinematics};
use orientation::{OrientationState, RotationRequest};
use probes::{FootProbe, StancePlane, Unsupported};

/// Whether a measured terrain request currently owns a visual foot correction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum TerrainMode {
    /// The current physical/action state does not permit terrain acquisition.
    #[default]
    Disabled,
    /// No complete, usable terrain constraint was established.
    Unsupported,
    /// An actual surface owns the current request; residuals remain observable.
    Active,
    /// A former terrain correction is returning to the authored goal.
    Recovering,
}

/// Geometric purpose of a terrain request, separate from source contact leases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum TerrainKind {
    /// A real Idle/CrouchIdle stance may reach a lower or higher support.
    Standing,
    /// An authored stance window may place the weighted sole on support.
    Stance,
    /// A free swing may only lift away from actual solid geometry.
    SwingClearance,
}

/// Why acquisition or exact geometric satisfaction was unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum TerrainReason {
    /// Air, preview, Roll or a masked lower-body action forbids new acquisition.
    DisabledPose,
    /// Verified active-model sole data is absent or invalid.
    GeometryUnavailable,
    /// No valid sampled collision scene is available.
    SurfaceUnavailable,
    /// A required finite support ray missed.
    Missing,
    /// A nearer solid or steep surface prevents a support.
    Blocked,
    /// The real surface lies outside the configured vertical correction range.
    OutOfStepRange,
    /// Landmarks belong to different physical surfaces.
    MixedSupport,
    /// Landmarks do not describe one physical plane.
    NonCoplanar,
    /// The actual sole extends beyond the finite support.
    IncompleteCoverage,
    /// Another object occludes the proposed support inside the sole footprint.
    Occluded,
    /// The raw hierarchy or a candidate could not be evaluated safely.
    InvalidPose,
    /// Bone lengths and the bounded pelvis prevent the requested placement.
    ReachLimited,
    /// The bounded candidate search retained a nonzero residual.
    IterationLimit,
}

/// Outcome of an actual finite support ray.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub enum TerrainProbeKind {
    /// No physical intersection in range.
    #[default]
    Miss,
    /// The nearest physical surface passed the requested slope limit.
    Hit,
    /// The ray originated inside a solid.
    Inside,
    /// A nearer surface is too steep to support the foot.
    Steep,
}

/// Actual query result; absent normals are never invented for solid-origin hits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct TerrainProbe {
    /// Distinguishes accepted, absent and blocked support.
    pub kind: TerrainProbeKind,
    /// Stable physical surface identity, if any.
    pub key: Option<SurfaceKey>,
    /// Actual intersection or blocked origin in world coordinates.
    pub point: Option<[f32; 3]>,
    /// Actual outward unit normal, only for a valid hit.
    pub normal: Option<[f32; 3]>,
    /// Distance along the recorded downward ray.
    pub distance_m: Option<f32>,
}
impl From<SurfaceQuery> for TerrainProbe {
    fn from(query: SurfaceQuery) -> Self {
        match query {
            SurfaceQuery::Miss => Self::default(),
            SurfaceQuery::Hit(hit) => Self {
                kind: TerrainProbeKind::Hit,
                key: Some(hit.key),
                point: Some(hit.point.to_array()),
                normal: Some(hit.normal.to_array()),
                distance_m: Some(hit.distance),
            },
            SurfaceQuery::Blocked(hit) => Self {
                kind: match hit.reason {
                    SurfaceBlockReason::Inside => TerrainProbeKind::Inside,
                    SurfaceBlockReason::Steep => TerrainProbeKind::Steep,
                },
                key: Some(hit.key),
                point: Some(hit.point.to_array()),
                normal: None,
                distance_m: Some(hit.distance),
            },
        }
    }
}

/// Finite-surface clearance at a point of an actual weighted shoe triangle.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct TerrainSample {
    /// Stable sampled physical surface identity.
    pub key: SurfaceKey,
    /// Actual local render-mesh entity bits; never a network identity.
    pub mesh: u64,
    /// Original primitive triangle ordinal retained by the sole extractor.
    pub triangle: u32,
    /// Original primitive vertex ordinals of this triangle.
    pub vertices: [u32; 3],
    /// Coordinates on that exact triangle, including clipped interior extrema.
    pub barycentric: [f32; 3],
    /// Skinned world point evaluated from the triangle.
    pub foot_point: [f32; 3],
    /// Actual finite surface point at the same XZ location.
    pub surface_point: [f32; 3],
    /// Actual supporting face normal.
    pub normal: [f32; 3],
    /// Signed separation along the surface normal.
    pub signed_distance_m: f32,
}

/// Source, terrain request and actual geometry remain independently observable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct TerrainContact {
    /// Ownership/recovery state; Active alone is not a clearance success claim.
    pub mode: TerrainMode,
    /// Intended kind of placement, when terrain is eligible.
    pub kind: Option<TerrainKind>,
    /// Collision sample used for this frame, never an authoritative plane substitute.
    pub stamp: Option<SurfaceSampleStamp>,
    /// Actual sampled surface owning an active request.
    pub key: Option<SurfaceKey>,
    /// Unmodified whole-source authored ball position.
    pub source_ball_world: [f32; 3],
    /// Existing source-contact goal before terrain.
    pub contact_ball_world: [f32; 3],
    /// Selected terrain-adjusted ball goal.
    pub requested_ball_world: [f32; 3],
    /// Fresh propagated ball after every procedural stage, including body recovery.
    pub final_ball_world: [f32; 3],
    /// Raw authored world foot orientation, in xyzw order.
    pub source_rotation_world: [f32; 4],
    /// Existing bounded source-contact orientation before terrain.
    pub contact_rotation_world: [f32; 4],
    /// Once-per-frame bounded terrain orientation used for every height trial.
    pub requested_rotation_world: [f32; 4],
    /// Fresh final world foot orientation after the common body pipeline.
    pub final_rotation_world: [f32; 4],
    /// Terrain translation relative to the source-contact goal, in world metres.
    pub offset_world: [f32; 3],
    /// Smallest actual sole-to-finite-surface signed distance, when measurable.
    pub minimum_signed_distance_m: Option<f32>,
    /// Unsatisfied requested clearance in metres; never added to the source oracle.
    pub residual_m: Option<f32>,
    /// At least one analytic reach constraint for this leg was limited.
    pub limited: bool,
    /// Number of pure candidate evaluations used by the selected solve.
    pub iterations: u32,
    /// Explicit failure/recovery explanation, if any.
    pub reason: Option<TerrainReason>,
    /// Four rays from the initial candidate before this frame's normal/height fitting.
    /// Standing/stance candidates may include a retained terrain translation.
    pub initial_probes: [TerrainProbe; 4],
    /// Four actual ray results after the complete procedural pipeline.
    pub final_probes: [TerrainProbe; 4],
    /// Actual minimum triangle witness after the complete procedural pipeline.
    pub minimum_sample: Option<TerrainSample>,
}

#[derive(Clone, Copy)]
struct FootMemory {
    offset: Vec3,
    normal_local: Quat,
    mass: f32,
    key: Option<SurfaceKey>,
}
impl Default for FootMemory {
    fn default() -> Self {
        Self {
            offset: Vec3::ZERO,
            normal_local: Quat::IDENTITY,
            mass: 0.0,
            key: None,
        }
    }
}
impl FootMemory {
    fn retained(self) -> bool {
        self.offset != Vec3::ZERO || rotation_angle(self.normal_local) > 1.0e-6
    }

    fn recovered(self, config: TerrainConfig, dt: f32, angular_speed: f32) -> Self {
        let offset = self.offset + (-self.offset).clamp_length_max(config.recovery_speed_mps * dt);
        let angle = rotation_angle(self.normal_local);
        let mass = (self.mass - config.recovery_speed_mps * dt / config.max_step_m).max(0.0);
        let normal_local = if mass <= 0.0 || angle <= angular_speed * dt || angle <= 1.0e-6 {
            Quat::IDENTITY
        } else {
            self.normal_local
                .slerp(Quat::IDENTITY, angular_speed * dt / angle)
                .normalize()
        };
        if offset.length() <= 1.0e-6 && normal_local == Quat::IDENTITY {
            Self::default()
        } else {
            Self {
                offset,
                normal_local,
                mass,
                key: None,
            }
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct State {
    rig: Option<Arc<SoleRig>>,
    /// Inputs of the last refused build: not retried until they change.
    failed: Option<super::sole::SoleKey>,
    /// Sole rig builds attempted for the current model.
    builds: u32,
    feet: [FootMemory; 2],
    contacts: [TerrainContact; 2],
    stance_clearance_m: [Option<f32>; 2],
}
impl State {
    pub(super) fn contacts(&self) -> &[TerrainContact; 2] {
        &self.contacts
    }
    /// Whether the current model has a sole rig to fit to the terrain.
    pub(super) fn fitted(&self) -> bool {
        self.rig.is_some()
    }
    /// Sole rig builds attempted for the current model.
    pub(super) fn builds(&self) -> u32 {
        self.builds
    }
}

pub(super) struct Context {
    pub owner: Entity,
    pub model: Option<Entity>,
    pub grounded: bool,
    pub moving: bool,
    pub rolling: bool,
    pub preview: bool,
    pub dt: f32,
    pub orientation_prior: [OrientationState; 2],
    pub rotation_requests: [Option<RotationRequest>; 2],
    pub support: Option<GroundSupport>,
    pub run_contacts: [f32; 2],
}

const STANCE_WEIGHT_MIN: f32 = 0.05;
// Full-cycle LBS on the verified Jog and male-a treads measured less than
// 42 mm of authored hover, including both contact fades.
const RUN_SOURCE_LOWER_LIMIT_M: f32 = 0.045;
const RUN_SOLE_SHA256: &str = "e64022d2823fe2615b3e5e978cf92c12778fdf62d4c2b32ca3f302f4b64aa552";

pub(super) fn stance_contribution(weight: f32) -> f32 {
    ((weight - STANCE_WEIGHT_MIN) / (1.0 - STANCE_WEIGHT_MIN)).clamp(0.0, 1.0)
}

fn verified_run_floor(
    scene: &SurfaceScene,
    support: GroundSupport,
    margin_m: f32,
) -> Option<StancePlane> {
    let key = support.surface?.key;
    let point = Vec3::from_array(support.point);
    let normal = Vec3::from_array(support.normal);
    if normal.y < 1.0 - 1.0e-5 {
        return None;
    }
    let SurfaceQuery::Hit(hit) = scene
        .query(
            point + Vec3::Y * margin_m,
            Vec3::NEG_Y,
            2.0 * margin_m,
            0.99,
        )
        .ok()?
    else {
        return None;
    };
    (hit.key == key
        && hit.normal.dot(normal) >= 1.0 - 1.0e-5
        && hit.normal.y >= 1.0 - 1.0e-5
        && (hit.point - point).dot(hit.normal).abs() <= 0.0001)
        .then_some(StancePlane {
            key: hit.key,
            point: hit.point,
            normal: hit.normal,
        })
}

fn rotation_angle(rotation: Quat) -> f32 {
    2.0 * Vec3::new(rotation.x, rotation.y, rotation.z)
        .length()
        .atan2(rotation.w.abs())
}

fn reason(unsupported: Unsupported) -> TerrainReason {
    match unsupported {
        Unsupported::Missing => TerrainReason::Missing,
        Unsupported::Blocked => TerrainReason::Blocked,
        Unsupported::OutOfStepRange => TerrainReason::OutOfStepRange,
        Unsupported::MixedSupport => TerrainReason::MixedSupport,
        Unsupported::NonCoplanar => TerrainReason::NonCoplanar,
        Unsupported::IncompleteCoverage => TerrainReason::IncompleteCoverage,
        Unsupported::Occluded => TerrainReason::Occluded,
    }
}

fn base_contact(target: LegTarget, stamp: Option<SurfaceSampleStamp>) -> TerrainContact {
    TerrainContact {
        stamp,
        source_ball_world: target.source_ball.to_array(),
        contact_ball_world: target.ball.to_array(),
        requested_ball_world: target.ball.to_array(),
        final_ball_world: target.authored_ball.to_array(),
        source_rotation_world: target.authored_foot.rotation.to_array(),
        contact_rotation_world: target.rotation.to_array(),
        requested_rotation_world: target.rotation.to_array(),
        final_rotation_world: target.authored_foot.rotation.to_array(),
        ..default()
    }
}

fn sole_normal(foot: &SoleFoot) -> Option<Vec3> {
    let mut normal = (foot.landmarks[1] - foot.landmarks[0])
        .cross(foot.landmarks[2] - foot.landmarks[0])
        .try_normalize()?;
    if normal.y < 0.0 {
        normal = -normal;
    }
    Some(normal)
}

fn measure(contact: &mut TerrainContact, probe: &FootProbe, foot: &SoleFoot) {
    contact.final_probes = probe.raw_hits.map(TerrainProbe::from);
    contact.minimum_signed_distance_m = probe.minimum.map(|sample| sample.signed_distance);
    contact.minimum_sample = probe.minimum.and_then(|sample| {
        let triangle = foot.triangles.get(sample.triangle)?;
        let points = [
            foot.vertices.get(triangle.vertices[0])?,
            foot.vertices.get(triangle.vertices[1])?,
            foot.vertices.get(triangle.vertices[2])?,
        ];
        if points.iter().any(|point| point.mesh != triangle.mesh) {
            return None;
        }
        Some(TerrainSample {
            key: sample.key,
            mesh: triangle.mesh.to_bits(),
            triangle: triangle.triangle,
            vertices: points.map(|point| point.vertex),
            barycentric: sample.barycentric,
            foot_point: sample.foot_point.to_array(),
            surface_point: sample.surface_point.to_array(),
            normal: sample.normal.to_array(),
            signed_distance_m: sample.signed_distance,
        })
    });
    if probe.minimum.is_some() && contact.minimum_sample.is_none() {
        contact.mode = TerrainMode::Unsupported;
        contact.reason = Some(TerrainReason::InvalidPose);
    }
}

struct Plan {
    candidate: Candidate,
    goals: [Goal; 2],
    feet: [FootMemory; 2],
    orientation: [OrientationState; 2],
    contacts: [TerrainContact; 2],
    stance_clearance_m: [Option<f32>; 2],
}

struct Builder<'a> {
    kinematics: Kinematics,
    sole: Option<SoleFrame<'a>>,
    scene: Option<&'a SurfaceScene>,
    targets: [LegTarget; 2],
    context: &'a Context,
    config: TerrainConfig,
    run_floor: Option<StancePlane>,
    angular_speed: f32,
    owner_rotation: Quat,
    prior: PelvisPrior,
    memories: [FootMemory; 2],
    contacts: [TerrainContact; 2],
    baseline_orientation: [OrientationState; 2],
    eligible: bool,
    standing: bool,
    evaluations: u32,
}

impl Builder<'_> {
    fn candidate(&mut self, goals: [Goal; 2]) -> Option<Candidate> {
        if self.evaluations >= self.config.solver_iterations {
            return None;
        }
        self.evaluations += 1;
        self.kinematics.trial(goals, self.prior, self.context.dt)
    }

    fn kind(&self, side: usize) -> TerrainKind {
        if self.standing {
            TerrainKind::Standing
        } else if self.targets[side].source_weight > STANCE_WEIGHT_MIN {
            // Only inside the authored contact window. A released foot still
            // fading its plant weight was held on the floor while the sprint
            // lifted it off the toe: the pelvis dropped 12 cm to reach, and the
            // foot dragged for a dozen frames (a 0.23 m joint jump in air).
            TerrainKind::Stance
        } else {
            TerrainKind::SwingClearance
        }
    }

    fn base_goals(&self) -> [Goal; 2] {
        self.targets.map(|target| Goal {
            ball: target.ball,
            rotation: target.rotation,
            active: target.weight > 0.0 || target.pose_blended,
        })
    }

    fn evaluate(&self, candidate: &Candidate) -> Option<([SoleFoot; 2], [FootProbe; 2])> {
        let sole = self.sole.as_ref()?.evaluate(&candidate.overrides).ok()?;
        let scene = self.scene?;
        let probes = [
            probes::probe(scene, &sole[0], &self.config).ok()?,
            probes::probe(scene, &sole[1], &self.config).ok()?,
        ];
        Some((sole, probes))
    }

    fn orient(&self, side: usize, memory: FootMemory) -> (Quat, OrientationState) {
        if rotation_angle(memory.normal_local) <= 1.0e-6 || memory.mass <= 0.0 {
            return (self.targets[side].rotation, self.baseline_orientation[side]);
        }
        let raw = self.targets[side].authored_foot.rotation;
        let raw_local = (self.owner_rotation.inverse() * raw).normalize();
        let base =
            self.context.rotation_requests[side].map_or(raw_local, |request| request.desired_local);
        let desired = (memory.normal_local * base).normalize();
        let request = RotationRequest::bounded(desired, raw_local, memory.mass);
        let mut history = self.context.orientation_prior[side];
        let output = history.update_requested(
            raw,
            self.owner_rotation,
            request,
            self.context.dt,
            self.angular_speed,
        );
        (output, history)
    }

    fn recovery(&mut self, why: TerrainReason) -> Option<Plan> {
        let feet = self
            .memories
            .map(|memory| memory.recovered(self.config, self.context.dt, self.angular_speed));
        let mut goals = self.base_goals();
        let mut orientation = self.baseline_orientation;
        let mut contacts = self.contacts;
        for side in 0..2 {
            goals[side].ball += feet[side].offset;
            let (rotation, history) = self.orient(side, feet[side]);
            goals[side].rotation = rotation;
            goals[side].active |= feet[side].retained();
            orientation[side] = history;
            contacts[side].mode = if feet[side].retained() {
                TerrainMode::Recovering
            } else if self.eligible {
                TerrainMode::Unsupported
            } else {
                TerrainMode::Disabled
            };
            contacts[side].kind = Some(self.kind(side));
            contacts[side].reason = Some(why);
            contacts[side].key = None;
        }
        self.contacts = contacts;
        if !feet.iter().any(|memory| memory.retained()) {
            return None;
        }
        let Some(candidate) = self.candidate(goals) else {
            for contact in &mut self.contacts {
                contact.mode = TerrainMode::Unsupported;
                contact.reason = Some(TerrainReason::IterationLimit);
                contact.iterations = self.evaluations;
            }
            return None;
        };
        Self::record_candidate(&mut contacts, &candidate, &goals, &feet, self.evaluations);
        Some(Plan {
            candidate,
            goals,
            feet,
            orientation,
            contacts,
            stance_clearance_m: [None; 2],
        })
    }

    fn record_candidate(
        contacts: &mut [TerrainContact; 2],
        candidate: &Candidate,
        goals: &[Goal; 2],
        feet: &[FootMemory; 2],
        iterations: u32,
    ) {
        for side in 0..2 {
            contacts[side].requested_ball_world = goals[side].ball.to_array();
            contacts[side].requested_rotation_world = goals[side].rotation.to_array();
            contacts[side].offset_world = feet[side].offset.to_array();
            contacts[side].limited = candidate.limited[side];
            contacts[side].iterations = iterations;
        }
    }

    fn solve(&mut self) -> Option<Plan> {
        for contact in &mut self.contacts {
            contact.mode = if self.eligible {
                TerrainMode::Unsupported
            } else {
                TerrainMode::Disabled
            };
            contact.reason = Some(TerrainReason::InvalidPose);
        }
        if !self.eligible {
            return self.recovery(TerrainReason::DisabledPose);
        }
        if self.sole.is_none() {
            return self.recovery(TerrainReason::GeometryUnavailable);
        }
        if self.scene.is_none() {
            return self.recovery(TerrainReason::SurfaceUnavailable);
        }
        // Probe the full source-contact request without advancing a temporal
        // state. Its geometry supplies a normal; the actual limited rotation
        // selected below remains fixed through all vertical iterations.
        let mut initial_goals = self.base_goals();
        for side in 0..2 {
            if self.kind(side) != TerrainKind::SwingClearance {
                initial_goals[side].ball += self.memories[side].offset;
                initial_goals[side].active |= self.memories[side].retained();
            }
            if self.kind(side) != TerrainKind::SwingClearance {
                let raw_local = (self.owner_rotation.inverse()
                    * self.targets[side].authored_foot.rotation)
                    .normalize();
                let source_desired = self.context.rotation_requests[side]
                    .map_or(raw_local, |request| request.desired_local);
                initial_goals[side].rotation =
                    (self.owner_rotation * self.memories[side].normal_local * source_desired)
                        .normalize();
            }
        }
        let initial = self.candidate(initial_goals)?;
        let Some((sole, first_probes)) = self.evaluate(&initial) else {
            return self.recovery(TerrainReason::SurfaceUnavailable);
        };
        let mut feet = self.memories;
        let mut contacts = self.contacts;
        let mut planes: [Option<StancePlane>; 2] = [None; 2];
        let mut active = [false; 2];
        for side in 0..2 {
            let kind = self.kind(side);
            contacts[side].kind = Some(kind);
            let probe = &first_probes[side];
            contacts[side].initial_probes = probe.raw_hits.map(TerrainProbe::from);
            measure(&mut contacts[side], probe, &sole[side]);
            let can_lift = probe.maximum_lift.is_some_and(|sample| {
                sample.vertical_correction > self.config.residual_tolerance_m
                    && sample.vertical_correction
                        <= self.config.max_step_m + self.config.clearance_m
            });
            active[side] = match kind {
                TerrainKind::Standing | TerrainKind::Stance => probe.stance.is_some(),
                TerrainKind::SwingClearance => can_lift,
            };
            if active[side] {
                contacts[side].mode = TerrainMode::Active;
                contacts[side].reason = None;
                feet[side].key = match kind {
                    TerrainKind::SwingClearance => probe.maximum_lift.map(|hit| hit.key),
                    _ => probe.stance.map(|plane| plane.key),
                };
                contacts[side].key = feet[side].key;
                if let Some(plane) = probe.stance.filter(|_| kind != TerrainKind::SwingClearance) {
                    planes[side] = Some(plane);
                    let mass = if kind == TerrainKind::Standing {
                        1.0
                    } else {
                        self.context.rotation_requests[side].map_or(
                            self.targets[side]
                                .source_weight
                                .max(self.targets[side].weight)
                                .clamp(0.0, 1.0),
                            |request| request.mass,
                        )
                    };
                    feet[side].normal_local = if kind == TerrainKind::Standing {
                        // A standing sole lies flat on its support. This sole
                        // already contains the retained desired terrain
                        // rotation: correct its measured geometry rather than
                        // reapplying that error to the source-only orientation.
                        let normal = sole_normal(&sole[side])?;
                        let alignment = Quat::IDENTITY
                            .slerp(leg_rotation_arc(normal, plane.normal), mass)
                            .normalize();
                        (self.owner_rotation.inverse()
                            * alignment
                            * self.owner_rotation
                            * self.memories[side].normal_local)
                            .normalize()
                    } else {
                        // A step keeps its authored roll (heel off, onto the
                        // toe) and only tilts with the support away from the
                        // authored flat ground. Laying the rolling sole flat
                        // dropped the pelvis 9 cm on flat ground to reach.
                        let tilt = Quat::IDENTITY
                            .slerp(leg_rotation_arc(Vec3::Y, plane.normal), mass)
                            .normalize();
                        let desired = (self.owner_rotation.inverse() * tilt * self.owner_rotation)
                            .normalize();
                        // From a standing sole laid flat (or any earlier
                        // tilt) the step's tilt is approached at the angular
                        // rate: set at once, a foot leaving a ramp edge
                        // sideways threw the calf 21 cm.
                        let previous = self.memories[side].normal_local;
                        let angle = previous.angle_between(desired);
                        let step = self.angular_speed * self.context.dt.max(0.0);
                        if angle <= step || angle <= 1.0e-6 {
                            desired
                        } else {
                            previous.slerp(desired, step / angle).normalize()
                        }
                    };
                    feet[side].mass = mass;
                } else {
                    feet[side].offset.y = feet[side]
                        .offset
                        .y
                        .max(swing_floor(self.memories[side].offset.y, self.context.dt));
                    // A foot leaving its stance untilts at the recovery rate:
                    // reset at once, a 30° ramp tilt threw the ankle and calf
                    // 21 cm in one frame at a stop.
                    let untilted = self.memories[side].recovered(
                        self.config,
                        self.context.dt,
                        self.angular_speed,
                    );
                    feet[side].normal_local = untilted.normal_local;
                    feet[side].mass = untilted.mass;
                }
            } else {
                let retained = feet[side].offset.y;
                feet[side] = feet[side].recovered(self.config, self.context.dt, self.angular_speed);
                if kind == TerrainKind::SwingClearance && retained < 0.0 {
                    feet[side].offset.y = swing_floor(retained, self.context.dt);
                }
                contacts[side].mode = if feet[side].retained() {
                    TerrainMode::Recovering
                } else {
                    TerrainMode::Unsupported
                };
                contacts[side].reason = probe.unsupported.map(reason);
                contacts[side].key = None;
            }
        }
        self.contacts = contacts;
        if !active.into_iter().any(|value| value) && !feet.iter().any(|memory| memory.retained()) {
            return None;
        }
        // The authored sole's own height over the support (the first probe
        // without the retained offset). A step's sole is drawn onto the
        // support in proportion to its authored contact weight: in a walk→run
        // cross-fade a lifted foot (23 cm, contact 0.11) was laid on the floor
        // and the pelvis dropped 13 cm to reach.
        //
        // The authored motion stands on flat ground at the body's support. A
        // step keeps its authored height above that ground over the actual
        // support (never below the clearance): on that ground itself nothing
        // moves, and a support lower or higher than it moves the foot by the
        // difference. Holding a late-stance sole, rolling onto the toe, at the
        // floor dropped the pelvis 11 cm in a plain walk.
        let mut targets_m = [self.config.clearance_m; 2];
        let mut run_delta_m = [0.0; 2];
        let mut run_limit_m = [0.0; 2];
        for side in 0..2 {
            if self.kind(side) == TerrainKind::Stance
                && let (Some(plane), Some(first)) = (planes[side], first_probes[side].minimum)
            {
                let retained = self.memories[side].offset.y;
                let authored = match self.context.support {
                    Some(support) => first.foot_point.y - retained - support.point[1],
                    None => {
                        let weight = self.targets[side].source_weight.clamp(0.0, 1.0);
                        (1.0 - weight) * (first.signed_distance - retained * plane.normal.y)
                    }
                };
                targets_m[side] = authored.max(self.config.clearance_m);
                let share = self.context.run_contacts[side];
                if share > 0.0
                    && self.run_floor.is_some_and(|floor| {
                        floor.key == plane.key
                            && floor.key == first.key
                            && floor.normal.dot(plane.normal) >= 1.0 - 1.0e-5
                            && (plane.point - floor.point).dot(floor.normal).abs() <= 0.0001
                    })
                {
                    let amount = (targets_m[side] - self.config.clearance_m)
                        .min(RUN_SOURCE_LOWER_LIMIT_M)
                        * share;
                    if amount > 0.0 {
                        targets_m[side] -= amount;
                        run_delta_m[side] = -amount;
                        run_limit_m[side] = RUN_SOURCE_LOWER_LIMIT_M * share;
                    }
                }
            }
        }
        let mut goals = self.base_goals();
        let mut orientation = self.baseline_orientation;
        for side in 0..2 {
            goals[side].ball += feet[side].offset + Vec3::Y * run_delta_m[side];
            let (rotation, history) = self.orient(side, feet[side]);
            goals[side].rotation = rotation;
            goals[side].active |= active[side] || feet[side].retained();
            orientation[side] = history;
        }
        let mut best: Option<(f64, Plan)> = None;
        while self.evaluations < self.config.solver_iterations {
            let candidate = self.candidate(goals)?;
            let limited = candidate.limited;
            let Some((evaluated_sole, measured)) = self.evaluate(&candidate) else {
                return self.recovery(TerrainReason::InvalidPose);
            };
            let mut residuals = [0.0_f32; 2];
            let mut violations = [0.0_f32; 2];
            let mut adjustments = [0.0_f32; 2];
            for side in 0..2 {
                measure(&mut contacts[side], &measured[side], &evaluated_sole[side]);
                if !active[side] {
                    continue;
                }
                if let Some(plane) = planes[side] {
                    if measured[side].stance.is_none_or(|actual| {
                        actual.key != plane.key || actual.normal.dot(plane.normal) < 1.0 - 1.0e-5
                    }) {
                        return self.recovery(
                            measured[side]
                                .unsupported
                                .map_or(TerrainReason::Missing, reason),
                        );
                    }
                    let sample = measured[side].minimum?;
                    let error = targets_m[side] - sample.signed_distance;
                    residuals[side] = error.abs();
                    let relative_distance =
                        sample.signed_distance - (targets_m[side] - self.config.clearance_m);
                    violations[side] = contact_band_error(
                        self.config.clearance_m - relative_distance,
                        self.config.residual_tolerance_m,
                    );
                    adjustments[side] = error / plane.normal.y;
                } else if let Some(sample) = measured[side].maximum_lift {
                    residuals[side] = (self.config.clearance_m - sample.signed_distance).max(0.0);
                    violations[side] =
                        (residuals[side] - self.config.residual_tolerance_m).max(0.0);
                    adjustments[side] = sample.vertical_correction.max(0.0);
                }
                contacts[side].residual_m = Some(residuals[side]);
            }
            // Each foot contributes its own distance to the accepted band.
            // A reach-limited opposite foot must not hide further improvement
            // of a reachable foot behind an unchanged maximum residual.
            let score = violations.into_iter().map(f64::from).sum::<f64>();
            let mut recorded = contacts;
            Self::record_candidate(&mut recorded, &candidate, &goals, &feet, self.evaluations);
            for side in 0..2 {
                if active[side] && violations[side] > 0.0 {
                    recorded[side].reason = Some(if candidate.limited[side] {
                        TerrainReason::ReachLimited
                    } else {
                        TerrainReason::IterationLimit
                    });
                }
            }
            if best.as_ref().is_none_or(|(old, _)| score < *old) {
                best = Some((
                    score,
                    Plan {
                        candidate,
                        goals,
                        feet,
                        orientation,
                        contacts: recorded,
                        stance_clearance_m: std::array::from_fn(|side| {
                            planes[side].map(|_| targets_m[side])
                        }),
                    },
                ));
            }
            if score == 0.0 {
                break;
            }
            for side in 0..2 {
                if !active[side] {
                    continue;
                }
                // A leg that cannot reach further down keeps its offset: on a
                // 30° ramp a planted foot behind the body piled up a −0.35 m
                // offset it never reached, and swung on with it 30 cm inside
                // the ramp.
                if limited[side] && adjustments[side] < 0.0 {
                    continue;
                }
                if run_limit_m[side] > 0.0 {
                    // This source correction is evaluated at the current phase.
                    // Refine it against weighted outsole geometry without
                    // carrying any residual into terrain memory or the swing.
                    run_delta_m[side] =
                        (run_delta_m[side] + adjustments[side]).clamp(-run_limit_m[side], 0.0);
                    goals[side].ball.y =
                        self.targets[side].ball.y + feet[side].offset.y + run_delta_m[side];
                    continue;
                }
                // A foot settles down continuously from the last frame's
                // offset (a stop on a ramp switched a recovering foot to
                // Standing and dropped it 10 cm in one frame); out of solid
                // geometry it lifts at once.
                let lowest =
                    self.memories[side].offset.y - OFFSET_DOWN_MPS * self.context.dt.max(0.0);
                feet[side].offset.y = (feet[side].offset.y + adjustments[side])
                    .max(lowest.min(feet[side].offset.y))
                    .clamp(-self.config.max_step_m, self.config.max_step_m);
                if self.kind(side) == TerrainKind::SwingClearance {
                    feet[side].offset.y = feet[side]
                        .offset
                        .y
                        .max(swing_floor(self.memories[side].offset.y, self.context.dt));
                }
                goals[side].ball = self.targets[side].ball + feet[side].offset;
            }
        }
        if best.is_none() {
            for contact in &mut self.contacts {
                contact.mode = TerrainMode::Unsupported;
                contact.reason = Some(TerrainReason::IterationLimit);
                contact.iterations = self.evaluations;
            }
        }
        best.map(|(_, mut plan)| {
            for contact in &mut plan.contacts {
                contact.iterations = self.evaluations;
            }
            plan
        })
    }
}

/// A swinging foot only lifts. An offset it kept lower from its stance (on a
/// slope behind the body, 20 cm) returns at a swing's own speed: snapped back
/// in one frame it jumped 24 cm; at the 0.5 m/s recovery rate it swung on
/// through the rising ramp for 40 frames.
const SWING_RETURN_MPS: f32 = 2.0;
/// Fastest settle of a foot's terrain offset onto lower support.
const OFFSET_DOWN_MPS: f32 = 1.0;

fn swing_floor(retained: f32, dt: f32) -> f32 {
    (retained + SWING_RETURN_MPS * dt.max(0.0)).min(0.0)
}

// Contact may approach the configured clearance from below. An equal error
// above it would leave the actual shoe floating, so it is not a converged
// contact. This does not alter the target or the measured residual diagnostic.
fn contact_band_error(error: f32, tolerance_m: f32) -> f32 {
    (-error).max(error - tolerance_m).max(0.0)
}

pub(super) fn correct(
    world: &mut World,
    state: &mut FootPlant,
    targets: &mut [Option<LegTarget>; 2],
    context: Context,
) -> bool {
    state.terrain.stance_clearance_m = [None; 2];
    let stamp = world
        .get_resource::<SurfaceScene>()
        .and_then(SurfaceScene::stamp);
    for (side, target) in targets.iter().enumerate() {
        state.terrain.contacts[side] = target.map_or_else(TerrainContact::default, |target| {
            base_contact(target, stamp)
        });
    }
    if context.preview || !context.dt.is_finite() || context.dt < 0.0 {
        state.terrain = State::default();
        return false;
    }
    let Some(definition) = world.get_resource::<Definition>() else {
        return false;
    };
    let config = definition.terrain;
    let angular_speed = definition.foot_contact_angular_speed_radians_per_second;
    if config.validate().is_err() {
        return false;
    }
    let playback = world.get::<CharacterPlayback>(context.owner);
    let overridden = playback.is_some_and(|playback| {
        playback
            .layer_states()
            .any(|layer| layer.layer == Layer::Legs && layer.weight > 0.00001)
    });
    let standing = !context.moving
        && playback.is_some_and(|playback| {
            [Role::Idle, Role::CrouchIdle]
                .into_iter()
                .map(|role| {
                    playback
                        .weights()
                        .get(&MotionKey::Stationary(role))
                        .copied()
                        .unwrap_or(0.0)
                })
                .sum::<f32>()
                >= 0.5
        });
    let eligible = context.grounded && !context.rolling && !overridden && state.body_lift <= 1.0e-6;
    if !eligible && !state.terrain.feet.iter().any(|memory| memory.retained()) {
        for contact in &mut state.terrain.contacts {
            contact.reason = Some(TerrainReason::DisabledPose);
        }
        return false;
    }
    let Some(model) = context.model else {
        state.terrain = State::default();
        return false;
    };
    let provenance = world
        .get::<CharacterVisual>(context.owner)
        .filter(|visual| visual.active_model() == Some(model))
        .and_then(CharacterVisual::visible_skin)
        .and_then(|skin_id| {
            world
                .get_resource::<CharacterAssets>()?
                .skin_sources
                .get(&skin_id)
                .map(|source| SoleProvenance {
                    skin_id,
                    model_path: source.model_path.clone(),
                    sha256: source.sha256.clone(),
                })
        });
    let scene = world
        .get_resource::<SurfaceScene>()
        .filter(|scene| scene.stamp().is_some());
    let run_floor = if context.run_contacts.iter().any(|share| *share > 0.0)
        && provenance.as_ref().is_some_and(|verified| {
            verified.skin_id.get() == 1
                && verified.model_path == "characters/skins/male-a.glb"
                && verified.sha256 == RUN_SOLE_SHA256
        }) {
        scene
            .zip(context.support)
            .and_then(|(scene, support)| verified_run_floor(scene, support, config.probe_margin_m))
    } else {
        None
    };
    if let Some(provenance) = provenance {
        let valid = state
            .terrain
            .rig
            .as_ref()
            .is_some_and(|rig| rig.valid_for(world, model, &provenance));
        if !valid {
            let key = super::sole::sole_key(world, model, &provenance);
            if key.is_none() || key != state.terrain.failed {
                state.terrain.builds = state.terrain.builds.saturating_add(1);
                match SoleRig::build(world, model, &provenance) {
                    Ok(rig) => {
                        state.terrain.rig = Some(Arc::new(rig));
                        state.terrain.failed = None;
                    }
                    Err(error) => {
                        warn!(
                            "Подошва скина {:?} отклонена: {error:?}",
                            provenance.skin_id
                        );
                        state.terrain.rig = None;
                        state.terrain.failed = key;
                    }
                }
            } else {
                state.terrain.rig = None;
            }
        }
    } else {
        state.terrain.rig = None;
    }
    let raw_targets = match *targets {
        [Some(left), Some(right)] => [left, right],
        _ => {
            state.terrain.feet = [FootMemory::default(); 2];
            return false;
        }
    };
    let Some(kinematics) = Kinematics::capture(world, raw_targets, state.hinge_axes) else {
        state.terrain.feet = [FootMemory::default(); 2];
        for contact in &mut state.terrain.contacts {
            contact.mode = TerrainMode::Unsupported;
            contact.reason = Some(TerrainReason::InvalidPose);
        }
        return false;
    };
    let Some(owner_rotation) = world_pose(world, context.owner).map(|pose| pose.rotation) else {
        return false;
    };
    let rig = state.terrain.rig.clone();
    let sole = rig.as_ref().and_then(|rig| rig.prepare(world).ok());
    let mut builder = Builder {
        kinematics,
        sole,
        scene,
        targets: raw_targets,
        context: &context,
        config,
        run_floor,
        angular_speed,
        owner_rotation,
        prior: PelvisPrior {
            offset: state.pelvis_offset,
            shift: state.pelvis_shift,
        },
        memories: state.terrain.feet,
        contacts: state.terrain.contacts,
        baseline_orientation: state.orientation,
        eligible,
        standing,
        evaluations: 0,
    };
    let solved = builder.solve();
    let Some(plan) = solved else {
        state.terrain.feet = state
            .terrain
            .feet
            .map(|memory| memory.recovered(config, context.dt, angular_speed));
        state.terrain.contacts = builder.contacts;
        for contact in &mut state.terrain.contacts {
            contact.iterations = builder.evaluations;
        }
        return false;
    };
    // The immutable SoleFrame/World borrows end with the pure builder. Every
    // chosen local, pelvis state and orientation state is committed only here.
    if plan
        .candidate
        .overrides
        .iter()
        .any(|(entity, _)| world.get::<Transform>(*entity).is_none())
    {
        return false;
    }
    for (entity, transform) in &plan.candidate.overrides {
        let Some(mut current) = world.get_mut::<Transform>(*entity) else {
            return false;
        };
        *current = *transform;
    }
    state.pelvis_offset = plan.candidate.pelvis.offset;
    state.pelvis_shift = plan.candidate.pelvis.shift;
    state.orientation = plan.orientation;
    state.terrain.feet = plan.feet;
    state.terrain.contacts = plan.contacts;
    state.terrain.stance_clearance_m = plan.stance_clearance_m;
    for side in 0..2 {
        state.contacts[side].reach_limited = plan.candidate.limited[side];
        if let Some(target) = &mut targets[side] {
            target.ball = plan.goals[side].ball;
            target.rotation = plan.goals[side].rotation;
        }
    }
    true
}

fn finish_clearance(
    contact: &mut TerrainContact,
    stance_target_m: Option<f32>,
    swing_sample_m: Option<f32>,
    config: TerrainConfig,
) {
    let (residual, violation) = if contact.kind == Some(TerrainKind::SwingClearance) {
        let residual = swing_sample_m.map_or_else(
            || contact.minimum_signed_distance_m.map(|_| 0.0),
            |distance| Some((config.clearance_m - distance).max(0.0)),
        );
        let violation = residual.map(|error| (error - config.residual_tolerance_m).max(0.0));
        (residual, violation)
    } else {
        stance_target_m
            .zip(contact.minimum_signed_distance_m)
            .map_or((None, None), |(target, distance)| {
                let error = target - distance;
                let violation = contact_band_error(error, config.residual_tolerance_m);
                // The weighted sole is measured again after propagation. At
                // the upper edge, one f32 step at 1/16 m covers the observed
                // roundoff of the metre-space stance poses.
                let final_violation = if contact.kind == Some(TerrainKind::Stance)
                    && !contact.limited
                    && error < 0.0
                    && violation <= f32::EPSILON / 16.0
                {
                    0.0
                } else {
                    violation
                };
                (Some(error.abs()), Some(final_violation))
            })
    };
    contact.residual_m = residual;
    if let Some(violation) = violation {
        contact.reason = if violation <= 0.0 {
            None
        } else if contact.limited {
            Some(TerrainReason::ReachLimited)
        } else {
            Some(TerrainReason::IterationLimit)
        };
    }
}

/// Refresh final measurements after the existing body-clearance stage; no
/// contact, pelvis or orientation history is advanced here.
pub(super) fn finish(world: &World, state: &mut FootPlant) {
    for side in 0..2 {
        if let Some(rig) = state.rigs[side] {
            if let Some(ball) = world_pose(world, rig.ball) {
                state.terrain.contacts[side].final_ball_world = ball.translation.to_array();
            }
            if let Some(foot) = world_pose(world, rig.foot) {
                state.terrain.contacts[side].final_rotation_world = foot.rotation.to_array();
            }
        }
    }
    let Some(config) = world
        .get_resource::<Definition>()
        .map(|definition| definition.terrain)
    else {
        return;
    };
    let Some(scene) = world.get_resource::<SurfaceScene>() else {
        return;
    };
    let Some(rig) = state.terrain.rig.as_ref() else {
        return;
    };
    let Some(feet) = rig
        .prepare(world)
        .ok()
        .and_then(|frame| frame.evaluate(&[]).ok())
    else {
        return;
    };
    for (side, foot) in feet.iter().enumerate() {
        let contact = &mut state.terrain.contacts[side];
        let Ok(probe) = probes::probe(scene, foot, &config) else {
            continue;
        };
        measure(contact, &probe, foot);
        if contact.mode == TerrainMode::Active {
            finish_clearance(
                contact,
                state.terrain.stance_clearance_m[side],
                probe.maximum_lift.map(|sample| sample.signed_distance),
                config,
            );
            if contact.kind != Some(TerrainKind::SwingClearance)
                && probe
                    .stance
                    .is_none_or(|plane| Some(plane.key) != contact.key)
            {
                contact.mode = TerrainMode::Unsupported;
                contact.reason = Some(probe.unsupported.map_or(TerrainReason::Missing, reason));
            }
            if contact.residual_m.is_none() {
                contact.mode = TerrainMode::Unsupported;
                contact.reason = Some(probe.unsupported.map_or(TerrainReason::Missing, reason));
            }
        }
    }
}
