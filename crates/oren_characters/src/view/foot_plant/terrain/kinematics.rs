//! Immutable pre-frame geometry for pure two-leg terrain candidates.

use super::super::{
    LegPose, LegTarget, PelvisChoice, PelvisPrior, ReachGeometry, capture_leg_pose, choose_pelvis,
    required_reach, shared_pelvis, solve_leg_pose, world_pose,
};
use bevy::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Goal {
    pub ball: Vec3,
    pub rotation: Quat,
    pub active: bool,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub overrides: Vec<(Entity, Transform)>,
    pub pelvis: PelvisChoice,
    pub limited: [bool; 2],
}

pub(super) struct Kinematics {
    poses: [LegPose; 2],
    reach: [ReachGeometry; 2],
    hinge_world: [Option<Vec3>; 2],
    // Pelvis, left thigh/calf/foot, right thigh/calf/foot. Every candidate starts
    // from these exact locals, including an inactive leg's untouched rotation.
    raw_local: [(Entity, Transform); 7],
    pelvis_parent: Transform,
}

fn valid_transform(pose: Transform) -> bool {
    pose.translation.is_finite()
        && pose.rotation.is_finite()
        && (pose.rotation.length_squared() - 1.0).abs() <= 0.01
        && pose.scale.is_finite()
        && pose.scale.abs().min_element() > 1.0e-8
}

impl Kinematics {
    pub(super) fn capture(
        world: &World,
        targets: [LegTarget; 2],
        hinge_local: [Option<Vec3>; 2],
    ) -> Option<Self> {
        let pelvis = shared_pelvis(world, &targets.map(Some))?;
        let pelvis_parent = world_pose(world, world.get::<ChildOf>(pelvis)?.parent())?;
        let poses = [
            capture_leg_pose(world, targets[0].rig)?,
            capture_leg_pose(world, targets[1].rig)?,
        ];
        let entities = [
            pelvis,
            targets[0].rig.thigh,
            targets[0].rig.calf,
            targets[0].rig.foot,
            targets[1].rig.thigh,
            targets[1].rig.calf,
            targets[1].rig.foot,
        ];
        if entities
            .iter()
            .enumerate()
            .any(|(index, entity)| entities[..index].contains(entity))
            || !valid_transform(pelvis_parent)
        {
            return None;
        }
        let mut raw_local = [(pelvis, Transform::IDENTITY); 7];
        for (slot, entity) in raw_local.iter_mut().zip(entities) {
            let local = *world.get::<Transform>(entity)?;
            if !valid_transform(local) {
                return None;
            }
            *slot = (entity, local);
        }
        let mut reach = [ReachGeometry {
            hip: Vec3::ZERO,
            knee: Vec3::ZERO,
            authored_foot: Transform::IDENTITY,
            ball_offset: Vec3::ZERO,
        }; 2];
        let mut hinge_world = [None; 2];
        for side in 0..2 {
            let rig = targets[side].rig;
            let pose = poses[side];
            if world.get::<ChildOf>(rig.calf)?.parent() != rig.thigh
                || world.get::<ChildOf>(rig.foot)?.parent() != rig.calf
                || world.get::<ChildOf>(rig.ball)?.parent() != rig.foot
                || ![pose.hip, pose.knee, pose.ankle, targets[side].authored_foot]
                    .into_iter()
                    .all(valid_transform)
                || !pose.ball_offset.is_finite()
                || hinge_local[side]
                    .is_some_and(|axis| !axis.is_finite() || axis.length_squared() <= 1.0e-12)
            {
                return None;
            }
            reach[side] = ReachGeometry {
                hip: pose.hip.translation,
                knee: pose.knee.translation,
                authored_foot: targets[side].authored_foot,
                ball_offset: pose.ball_offset,
            };
            hinge_world[side] = hinge_local[side].map(|axis| pose.knee.rotation * axis);
        }
        Some(Self {
            poses,
            reach,
            hinge_world,
            raw_local,
            pelvis_parent,
        })
    }

    pub(super) fn trial(&self, goals: [Goal; 2], prior: PelvisPrior, dt: f32) -> Option<Candidate> {
        if !dt.is_finite()
            || dt < 0.0
            || !prior.offset.is_finite()
            || prior.offset < 0.0
            || !prior.shift.is_finite()
            || goals.iter().any(|goal| {
                !goal.ball.is_finite()
                    || !goal.rotation.is_finite()
                    || (goal.rotation.length_squared() - 1.0).abs() > 0.01
            })
        {
            return None;
        }
        let needs = [
            required_reach(
                self.reach[0],
                goals[0].ball,
                goals[0].rotation,
                goals[0].active,
            )?,
            required_reach(
                self.reach[1],
                goals[1].ball,
                goals[1].rotation,
                goals[1].active,
            )?,
        ];
        let pelvis = choose_pelvis(prior, needs, dt);
        if !pelvis.shift.is_finite() || !pelvis.offset.is_finite() {
            return None;
        }
        let mut overrides = self.raw_local.to_vec();
        let shifted = pelvis.shift != Vec3::ZERO;
        if shifted {
            let local_delta =
                self.pelvis_parent.rotation.inverse() * pelvis.shift / self.pelvis_parent.scale;
            overrides[0].1.translation += local_delta;
        }
        let mut limited = [false; 2];
        for side in 0..2 {
            if !goals[side].active && !shifted {
                continue;
            }
            let mut pose = self.poses[side];
            pose.hip.translation += pelvis.shift;
            pose.knee.translation += pelvis.shift;
            pose.ankle.translation += pelvis.shift;
            let rotations = solve_leg_pose(
                pose,
                goals[side].ball,
                goals[side].rotation,
                self.hinge_world[side],
            )?;
            for (joint, rotation) in rotations.local.into_iter().enumerate() {
                overrides[1 + side * 3 + joint].1.rotation = rotation;
            }
            limited[side] = rotations.limited;
        }
        Some(Candidate {
            overrides,
            pelvis,
            limited,
        })
    }
}
