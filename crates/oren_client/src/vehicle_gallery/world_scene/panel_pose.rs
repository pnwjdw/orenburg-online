//! Interpolate authoritative panel targets from the exact stock hinge rest poses.

use bevy::prelude::*;
use oren_shared::{VehiclePanel, VehiclePanels};
use oren_vehicles::{StockHinge, reviewed_stock_hinge};

const OPEN_SECONDS: f32 = 0.42;

#[derive(Clone, Copy)]
struct Binding {
    entity: Entity,
    rest: Transform,
    hinge: StockHinge,
    progress: f32,
}

pub(super) struct PanelBindings([Option<Binding>; VehiclePanel::ALL.len()]);

impl PanelBindings {
    /// Bound panel nodes in `VehiclePanel::ALL` order.
    pub(super) fn entities(&self) -> [Option<Entity>; VehiclePanel::ALL.len()] {
        self.0.map(|binding| binding.map(|binding| binding.entity))
    }

    pub(super) fn read(world: &World, root: Entity, model: &str, sha: &str) -> Self {
        let profiles = VehiclePanel::ALL.map(|slot| reviewed_stock_hinge(model, sha, slot.node()));
        let mut bindings = [None; VehiclePanel::ALL.len()];
        if profiles.iter().all(Option::is_none) {
            return Self(bindings);
        }
        let mut seen = [false; VehiclePanel::ALL.len()];
        let mut pending = vec![root];
        while let Some(entity) = pending.pop() {
            if let Some(children) = world.get::<Children>(entity) {
                pending.extend(children.iter());
            }
            let Some(name) = world.get::<Name>(entity) else {
                continue;
            };
            let Some(index) = VehiclePanel::ALL
                .iter()
                .position(|slot| slot.node() == name.as_str())
            else {
                continue;
            };
            let Some(hinge) = profiles[index] else {
                continue;
            };
            bindings[index] = match (seen[index], world.get::<Transform>(entity)) {
                (false, Some(rest))
                    if rest.translation.distance(Vec3::from_array(hinge.pivot)) <= 0.0001 =>
                {
                    Some(Binding {
                        entity,
                        rest: *rest,
                        hinge,
                        progress: 0.0,
                    })
                }
                _ => None,
            };
            seen[index] = true;
        }
        Self(bindings)
    }

    pub(super) fn apply(&mut self, world: &mut World, targets: VehiclePanels) {
        let dt = world.get_resource::<Time>().map_or(0.0, Time::delta_secs);
        let step = dt / OPEN_SECONDS;
        for (slot, binding) in VehiclePanel::ALL.into_iter().zip(&mut self.0) {
            let Some(binding) = binding else { continue };
            let target = f32::from(u8::from(targets.open(slot)));
            binding.progress += (target - binding.progress).clamp(-step, step);
            let p = binding.progress;
            let eased = p * p * (3.0 - 2.0 * p);
            let angle = binding.hinge.angle * eased;
            if let Some(mut transform) = world.get_mut::<Transform>(binding.entity) {
                *transform = binding.rest;
                transform.rotation *=
                    Quat::from_axis_angle(Vec3::from_array(binding.hinge.axis), angle);
            }
        }
    }
}
