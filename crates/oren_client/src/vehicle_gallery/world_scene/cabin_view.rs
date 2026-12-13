//! Cabin controls seen from outside and inside: two wiper arms sweeping the
//! windscreen by the switch position (and while the washer sprays, with a
//! swish per sweep in the player's own car), the interior light (switched
//! on, or with any door open) and the driver's side glass lowered.
use super::{VehicleView, WorldCars};
use crate::replication::{ClientWorld, VehicleFrame};
use bevy::{camera::primitives::Aabb, prelude::*};
use oren_shared::{NetId, VehicleCabin, VehiclePanel, VehiclePanels, wiper_sweep};
use std::collections::BTreeMap;

/// The arm turns this far from parked to fully up, radians.
const SWEEP_RADIANS: f32 = 1.5;
/// Windscreen rake from vertical, radians.
const RAKE: f32 = 0.95;

struct CarCabin {
    root: Entity,
    pivots: [Entity; 2],
    light: Entity,
    /// Left-side glass meshes (the driver's window).
    left_glass: Vec<Entity>,
    swept_up: bool,
}

#[derive(Default, Resource)]
pub(crate) struct CabinView {
    cars: BTreeMap<NetId, CarCabin>,
    arm: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<CabinView>()
        .add_systems(Update, present_cabin.after(super::sync_world_cars));
}

/// Interior light: its switch, or any open door.
pub(crate) fn interior_lit(cabin: VehicleCabin, panels: VehiclePanels) -> bool {
    cabin.interior()
        || [
            VehiclePanel::DoorFrontLeft,
            VehiclePanel::DoorFrontRight,
            VehiclePanel::DoorRearLeft,
            VehiclePanel::DoorRearRight,
        ]
        .into_iter()
        .any(|door| panels.open(door))
}

/// Wiper pivots at the foot of the windscreen, in the root frame (front −Z).
pub(crate) fn wiper_pivots(lows: Vec3, highs: Vec3) -> [Vec3; 2] {
    let width = highs.x - lows.x;
    let middle = (highs.x + lows.x) * 0.5;
    let height = highs.y - lows.y;
    let length = highs.z - lows.z;
    let y = lows.y + height * 0.6;
    let z = lows.z + length * 0.3;
    [
        Vec3::new(middle - width * 0.3, y, z),
        Vec3::new(middle + width * 0.02, y, z),
    ]
}

/// Pivot rotation: the windscreen plane (tilted back by the rake), then the
/// sweep about its normal. Parked arms point to the right (+X).
pub(crate) fn pivot_rotation(sweep: f32) -> Quat {
    Quat::from_rotation_x(RAKE) * Quat::from_rotation_z(sweep * SWEEP_RADIANS)
}

fn left_glass(world: &World, root: Entity, lows: Vec3, highs: Vec3) -> Vec<Entity> {
    let Some(root_inverse) = world
        .get::<GlobalTransform>(root)
        .map(|transform| transform.affine().inverse())
    else {
        return Vec::new();
    };
    let half = (highs - lows) * 0.5;
    let middle = (highs + lows) * 0.5;
    let mut found = Vec::new();
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        let (Some(aabb), Some(global)) = (
            world.get::<Aabb>(entity),
            world.get::<GlobalTransform>(entity),
        ) else {
            continue;
        };
        let name = world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default();
        let material = world
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .and_then(|handle| world.resource::<Assets<StandardMaterial>>().get(&handle.0));
        if !super::damage::is_glass(&name, material) {
            continue;
        }
        let centre =
            (root_inverse * global.affine()).transform_point3(Vec3::from(aabb.center)) - middle;
        if super::damage::glass_slot(centre, half.z, half.x) == 2 {
            found.push(entity);
        }
    }
    found
}

fn present_cabin(world: &mut World) {
    let seconds = world.resource::<Time<Real>>().elapsed_secs_f64();
    let vehicles: Vec<(NetId, VehicleCabin, VehiclePanels, Vec3)> = world
        .resource::<VehicleFrame>()
        .0
        .iter()
        .map(|car| {
            (
                car.id,
                car.cabin,
                car.panels,
                Vec3::from_array(car.pose.position),
            )
        })
        .collect();
    let local = world
        .resource::<ClientWorld>()
        .identity
        .as_ref()
        .map(|identity| identity.player);
    let own_car = world
        .resource::<VehicleFrame>()
        .0
        .iter()
        .find(|car| local.is_some() && car.occupants.contains(&local))
        .map(|car| car.id);
    let broken_left: BTreeMap<NetId, bool> = world
        .resource::<ClientWorld>()
        .vehicle_damage
        .iter()
        .map(|(id, state)| (*id, state.glass.get(2).is_some_and(|pane| *pane == 0)))
        .collect();
    let ready: Vec<(NetId, Entity)> = world
        .resource::<WorldCars>()
        .0
        .iter()
        .filter_map(|(id, view)| match view {
            VehicleView::Ready { root, .. } => Some((*id, *root)),
            _ => None,
        })
        .collect();
    let mut sounds = Vec::new();
    world.resource_scope(|world, mut view: Mut<CabinView>| {
        if view.arm.is_none() {
            let mesh = world
                .resource_mut::<Assets<Mesh>>()
                .add(Cuboid::new(1.0, 0.025, 0.02));
            let material = world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: Color::srgb(0.03, 0.03, 0.03),
                    perceptual_roughness: 0.6,
                    ..default()
                });
            view.arm = Some((mesh, material));
        }
        let Some((arm_mesh, arm_material)) = view.arm.clone() else {
            return;
        };
        view.cars.retain(|id, car| {
            ready
                .iter()
                .any(|(ready_id, root)| ready_id == id && *root == car.root)
        });
        for (id, root) in &ready {
            if view.cars.contains_key(id) {
                continue;
            }
            let Some((lows, highs)) = super::lamps::body_extent(world, *root) else {
                continue;
            };
            let arm_length = (highs.x - lows.x) * 0.42;
            let pivots = wiper_pivots(lows, highs).map(|at| {
                let pivot = world
                    .spawn((
                        Name::new("vehicle-wiper"),
                        Transform::from_translation(at).with_rotation(pivot_rotation(0.0)),
                        Visibility::default(),
                        ChildOf(*root),
                    ))
                    .id();
                world.spawn((
                    Name::new("vehicle-wiper-arm"),
                    Mesh3d(arm_mesh.clone()),
                    MeshMaterial3d(arm_material.clone()),
                    Transform::from_translation(Vec3::new(arm_length * 0.5, 0.0, 0.015))
                        .with_scale(Vec3::new(arm_length, 1.0, 1.0)),
                    bevy::light::NotShadowCaster,
                    ChildOf(pivot),
                ));
                pivot
            });
            let middle = (highs + lows) * 0.5;
            let light = world
                .spawn((
                    Name::new("vehicle-interior-light"),
                    PointLight {
                        color: Color::srgb(1.0, 0.9, 0.75),
                        intensity: 250.0,
                        range: 3.0,
                        radius: 0.05,
                        shadow_maps_enabled: false,
                        ..default()
                    },
                    Transform::from_translation(Vec3::new(
                        middle.x,
                        lows.y + (highs.y - lows.y) * 0.85,
                        middle.z - (highs.z - lows.z) * 0.05,
                    )),
                    Visibility::Hidden,
                    ChildOf(*root),
                ))
                .id();
            let left_glass = left_glass(world, *root, lows, highs);
            view.cars.insert(
                *id,
                CarCabin {
                    root: *root,
                    pivots,
                    light,
                    left_glass,
                    swept_up: false,
                },
            );
        }
        for (id, car) in &mut view.cars {
            let Some((_, cabin, panels, at)) = vehicles.iter().find(|(vehicle, ..)| vehicle == id)
            else {
                continue;
            };
            // Each car runs its own wiper phase.
            let phase = seconds + (id.get() % 7) as f64 * 0.37;
            let sweep = wiper_sweep(cabin.wipers(), cabin.washer(), phase);
            for pivot in car.pivots {
                if let Some(mut transform) = world.get_mut::<Transform>(pivot) {
                    transform.rotation = pivot_rotation(sweep);
                }
            }
            let up = sweep > 0.5;
            if up && !car.swept_up && Some(*id) == own_car {
                sounds.push((oren_audio::WeaponCue::Wiper, at.to_array()));
            }
            car.swept_up = up;
            let lit = interior_lit(*cabin, *panels);
            if let Some(mut visibility) = world.get_mut::<Visibility>(car.light) {
                let wanted = if lit {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                if *visibility != wanted {
                    *visibility = wanted;
                }
            }
            let broken = broken_left.get(id).copied().unwrap_or(false);
            for glass in &car.left_glass {
                if let Some(mut visibility) = world.get_mut::<Visibility>(*glass) {
                    let wanted = if cabin.window_down() || broken {
                        Visibility::Hidden
                    } else {
                        Visibility::Inherited
                    };
                    if *visibility != wanted {
                        *visibility = wanted;
                    }
                }
            }
        }
    });
    let mut client = world.resource_mut::<ClientWorld>();
    for (cue, at) in sounds {
        client
            .weapons
            .push_sound(crate::weapon_view::SoundCue::at(cue, Some(at)));
    }
}
