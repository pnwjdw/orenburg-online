//! Bind each original wheel and reuse its authored pivot and rest orientation.

use bevy::prelude::*;
use oren_shared::VehicleWheelPose;
use std::collections::BTreeMap;

const WHEEL_NAMES: [&str; 8] = [
    "wheel_fl",
    "wheel_fr",
    "wheel_rl",
    "wheel_rr",
    "wheel_ml",
    "wheel_mr",
    "wheel_mfl",
    "wheel_mfr",
];

pub(super) struct WheelBindings([Option<(Entity, Transform)>; WHEEL_NAMES.len()]);

impl WheelBindings {
    pub(super) fn replaces(&self, stock: &BTreeMap<String, Entity>, replaced: &[String]) -> bool {
        WHEEL_NAMES
            .iter()
            .zip(&self.0)
            .enumerate()
            .all(|(index, (&name, binding))| {
                let required = index < 4 || stock.contains_key(name);
                binding.is_some() == required
                    && replaced.iter().any(|node| node == name) == required
            })
    }

    pub(super) fn read(world: &World, root: Entity) -> Self {
        let mut pending = vec![root];
        let mut bindings = [None; WHEEL_NAMES.len()];
        let mut seen = [false; WHEEL_NAMES.len()];
        while let Some(entity) = pending.pop() {
            if let Some(children) = world.get::<Children>(entity) {
                pending.extend(children.iter());
            }
            let Some(name) = world.get::<Name>(entity) else {
                continue;
            };
            let Some(index) = WHEEL_NAMES.iter().position(|&wheel| name.as_str() == wheel) else {
                continue;
            };
            bindings[index] = if seen[index] {
                None
            } else {
                world
                    .get::<Transform>(entity)
                    .copied()
                    .map(|rest| (entity, rest))
            };
            seen[index] = true;
        }
        Self(bindings)
    }

    pub(super) fn apply(
        &self,
        world: &mut World,
        wheels: [VehicleWheelPose; 4],
        middle: Option<[VehicleWheelPose; 2]>,
        front_middle: Option<[VehicleWheelPose; 2]>,
    ) {
        let slots =
            |pair: Option<[VehicleWheelPose; 2]>| pair.map_or([None; 2], |pair| pair.map(Some));
        let poses = wheels
            .map(Some)
            .into_iter()
            .chain(slots(middle))
            .chain(slots(front_middle));
        for (binding, pose) in self.0.iter().zip(poses) {
            if let (Some((entity, rest)), Some(pose)) = (*binding, pose)
                && let Some(mut actual) = world.get_mut::<Transform>(entity)
            {
                *actual = rest;
                actual.translation.y += pose.lift;
                actual.rotation = Quat::from_rotation_y(-pose.steer)
                    * Quat::from_rotation_x(-pose.spin)
                    * rest.rotation;
            }
        }
    }
}
