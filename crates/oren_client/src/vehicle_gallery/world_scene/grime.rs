//! Dirt and water on car bodies (§M3, §783), from the snapshot's grime.
//!
//! Each painted part gets a translucent shell on its own mesh, drawn just in
//! front of it: muddy and matte with dirt, dark and glossy when wet. Paint and
//! damage keep their own materials; dents follow because the shell always
//! takes the part's current mesh. Glass, lamps and plates stay clean.

use super::{Overlay, VehicleView, WorldCars, damage::is_glass};
use crate::replication::ClientWorld;
use bevy::prelude::*;
use oren_shared::NetId;
use std::collections::BTreeMap;

/// Dirt in eight steps, water in four.
const DIRT_STEPS: u32 = 8;
const WET_STEPS: u32 = 4;
/// Seconds between rescans of a car's parts.
const RESCAN_SECONDS: f32 = 2.0;

#[derive(Component)]
struct GrimeShell;

struct CarGrime {
    root: Entity,
    level: (u8, u8),
    shells: Vec<(Entity, Entity)>,
    rescan: f32,
}

#[derive(Default, Resource)]
pub(crate) struct GrimeView {
    cars: BTreeMap<NetId, CarGrime>,
    materials: BTreeMap<(u8, u8), Handle<StandardMaterial>>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<GrimeView>()
        .add_systems(Update, present_grime.after(super::sync_world_cars));
}

/// Quantised dirt and water from the wire bytes.
pub(crate) fn level(grime: [u8; 2]) -> (u8, u8) {
    let step = |value: u8, steps: u32| ((u32::from(value) * steps + 127) / 255) as u8;
    (step(grime[0], DIRT_STEPS), step(grime[1], WET_STEPS))
}

/// The shell for one level: mud thickens and dulls the paint, water darkens
/// and adds a glossy film.
pub(crate) fn shell_material(level: (u8, u8)) -> StandardMaterial {
    let dirt = f32::from(level.0) / DIRT_STEPS as f32;
    let wet = f32::from(level.1) / WET_STEPS as f32;
    let mud = Vec3::new(0.24, 0.19, 0.13) * (1.0 - 0.45 * wet);
    let film = Vec3::splat(0.02);
    let mud_share = dirt / (dirt + 0.6 * wet).max(1e-3);
    let colour = mud * mud_share + film * (1.0 - mud_share);
    let alpha = (dirt * 0.62).max(wet * 0.32).min(0.75);
    StandardMaterial {
        base_color: Color::linear_rgba(colour.x, colour.y, colour.z, alpha),
        perceptual_roughness: (0.95 * mud_share + 0.06 * (1.0 - mud_share)) * (1.0 - 0.5 * wet)
            + 0.03,
        reflectance: 0.3 + 0.5 * wet,
        alpha_mode: AlphaMode::Blend,
        depth_bias: 8.0,
        ..default()
    }
}

/// Painted parts of a car that carry dirt: meshes that are not glass and
/// not our own overlays.
fn body_parts(world: &World, root: Entity) -> Vec<Entity> {
    let materials = world.resource::<Assets<StandardMaterial>>();
    let mut parts = Vec::new();
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if world.get::<Overlay>(entity).is_some() || world.get::<Mesh3d>(entity).is_none() {
            continue;
        }
        let name = world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default();
        let material = world
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .and_then(|handle| materials.get(&handle.0));
        if !is_glass(&name, material) {
            parts.push(entity);
        }
    }
    parts
}

fn present_grime(world: &mut World) {
    let dt = world.resource::<Time>().delta_secs();
    let levels: BTreeMap<NetId, (u8, u8)> = world
        .resource::<ClientWorld>()
        .snapshots
        .latest()
        .map(|snapshot| {
            snapshot
                .vehicles
                .iter()
                .map(|car| (car.id, level(car.grime)))
                .collect()
        })
        .unwrap_or_default();
    let ready: Vec<(NetId, Entity)> = world
        .resource::<WorldCars>()
        .0
        .iter()
        .filter_map(|(id, view)| match view {
            VehicleView::Ready { root, .. } => Some((*id, *root)),
            _ => None,
        })
        .collect();
    world.resource_scope(|world, mut view: Mut<GrimeView>| {
        view.cars.retain(|id, car| {
            ready
                .iter()
                .any(|(ready_id, root)| ready_id == id && *root == car.root)
        });
        for (id, root) in &ready {
            let level = levels.get(id).copied().unwrap_or((0, 0));
            let car = view.cars.entry(*id).or_insert(CarGrime {
                root: *root,
                level: (0, 0),
                shells: Vec::new(),
                rescan: 0.0,
            });
            car.rescan -= dt;
            let clean = level == (0, 0);
            if clean {
                if !car.shells.is_empty() {
                    for (_, shell) in car.shells.drain(..) {
                        if let Ok(entity) = world.get_entity_mut(shell) {
                            entity.despawn();
                        }
                    }
                }
                car.level = level;
                continue;
            }
            if car.level == level && car.rescan > 0.0 {
                continue;
            }
            car.rescan = RESCAN_SECONDS;
            car.level = level;
            let material = view
                .materials
                .entry(level)
                .or_insert_with(|| {
                    world
                        .resource_mut::<Assets<StandardMaterial>>()
                        .add(shell_material(level))
                })
                .clone();
            let car = view.cars.get_mut(id).map(|car| &mut car.shells);
            let Some(shells) = car else {
                continue;
            };
            // Shells for parts that appeared, none for parts that are gone.
            let parts = body_parts(world, *root);
            shells.retain(|(part, shell)| {
                let keep = parts.contains(part) && world.get_entity(*shell).is_ok();
                if !keep && let Ok(entity) = world.get_entity_mut(*shell) {
                    entity.despawn();
                }
                keep
            });
            for part in parts {
                let mesh = world.get::<Mesh3d>(part).map(|mesh| mesh.0.clone());
                let Some(mesh) = mesh else {
                    continue;
                };
                match shells.iter().find(|(owner, _)| *owner == part) {
                    Some((_, shell)) => {
                        let shell = *shell;
                        if let Some(mut current) = world.get_mut::<Mesh3d>(shell)
                            && current.0 != mesh
                        {
                            current.0 = mesh;
                        }
                        if let Some(mut current) =
                            world.get_mut::<MeshMaterial3d<StandardMaterial>>(shell)
                        {
                            current.0 = material.clone();
                        }
                    }
                    None => {
                        let shell = world
                            .spawn((
                                Overlay,
                                GrimeShell,
                                Name::new("vehicle-grime"),
                                Mesh3d(mesh),
                                MeshMaterial3d(material.clone()),
                                Transform::IDENTITY,
                                bevy::light::NotShadowCaster,
                                ChildOf(part),
                            ))
                            .id();
                        shells.push((part, shell));
                    }
                }
            }
        }
    });
}
