//! Exterior lamps of every car: lenses that glow by the server's lamp state
//! (headlights, tail and stop lamps, amber signals blinking at 1.5 Hz,
//! reversing lamps) and real spot lights from the headlights of the nearest
//! cars. A lamp broken in the damage state stays dark and casts nothing.
use super::{VehicleView, WorldCars};
use crate::replication::{ClientWorld, VehicleFrame};
use bevy::{camera::primitives::Aabb, prelude::*};
use oren_shared::{HeadlightBeam, NetId, VehicleLights, blink_lit};
use std::collections::BTreeMap;

/// Cars whose headlights may cast real light at once (two spots each).
const LIT_CARS: usize = 4;
/// Beyond this distance headlights only glow.
const LIGHT_DISTANCE_M: f32 = 90.0;
const LOW_BEAM_LUMENS: f32 = 9_000.0;
const HIGH_BEAM_LUMENS: f32 = 22_000.0;
const LOW_BEAM_RANGE_M: f32 = 45.0;
const HIGH_BEAM_RANGE_M: f32 = 90.0;

/// Lens index: front left, front right, rear left, rear right (as damage).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Corner {
    FrontLeft,
    FrontRight,
    RearLeft,
    RearRight,
}

impl Corner {
    const ALL: [Self; 4] = [
        Self::FrontLeft,
        Self::FrontRight,
        Self::RearLeft,
        Self::RearRight,
    ];

    fn front(self) -> bool {
        matches!(self, Self::FrontLeft | Self::FrontRight)
    }

    fn left(self) -> bool {
        matches!(self, Self::FrontLeft | Self::RearLeft)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How one lens glows this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Glow {
    Off,
    Headlight,
    HighBeam,
    Tail,
    Stop,
    Signal,
    Reverse,
}

/// Main lens and signal lens of one corner.
pub(crate) fn corner_glow(
    lights: VehicleLights,
    corner: usize,
    broken: bool,
    blink: bool,
) -> (Glow, Glow) {
    if broken {
        return (Glow::Off, Glow::Off);
    }
    let front = corner < 2;
    let left = corner.is_multiple_of(2);
    let main = if front {
        match lights.beam() {
            HeadlightBeam::Off => Glow::Off,
            HeadlightBeam::Low => Glow::Headlight,
            HeadlightBeam::High => Glow::HighBeam,
        }
    } else if lights.brake() {
        Glow::Stop
    } else if lights.reverse() {
        Glow::Reverse
    } else if lights.beam() != HeadlightBeam::Off {
        Glow::Tail
    } else {
        Glow::Off
    };
    let blinking = if left {
        lights.left_blinks()
    } else {
        lights.right_blinks()
    };
    let signal = if blinking && blink {
        Glow::Signal
    } else {
        Glow::Off
    };
    (main, signal)
}

struct CarLamps {
    root: Entity,
    /// Main and signal lens per corner.
    lenses: [(Entity, Entity); 4],
    spots: [Entity; 2],
    shown: [(Glow, Glow); 4],
    horn: bool,
}

#[derive(Default, Resource)]
pub(crate) struct LampView {
    cars: BTreeMap<NetId, CarLamps>,
    materials: Option<BTreeMap<u8, Handle<StandardMaterial>>>,
    lens: Option<Handle<Mesh>>,
    /// Signal blink edges, for the relay click of the local car.
    pub(crate) last_blink: bool,
}

fn glow_code(glow: Glow) -> u8 {
    glow as u8
}

fn material_for(glow: Glow, signal_lens: bool) -> StandardMaterial {
    let (base, emissive) = match glow {
        Glow::Off if signal_lens => (Color::srgb(0.55, 0.35, 0.08), LinearRgba::BLACK),
        Glow::Off => (Color::srgb(0.75, 0.75, 0.72), LinearRgba::BLACK),
        Glow::Headlight => (Color::WHITE, LinearRgba::rgb(18.0, 17.0, 15.0)),
        Glow::HighBeam => (Color::WHITE, LinearRgba::rgb(40.0, 38.0, 34.0)),
        Glow::Tail => (Color::srgb(0.8, 0.1, 0.08), LinearRgba::rgb(3.0, 0.15, 0.1)),
        Glow::Stop => (Color::srgb(1.0, 0.15, 0.1), LinearRgba::rgb(16.0, 0.8, 0.4)),
        Glow::Signal => (Color::srgb(1.0, 0.6, 0.1), LinearRgba::rgb(20.0, 9.0, 0.8)),
        Glow::Reverse => (Color::WHITE, LinearRgba::rgb(10.0, 10.0, 10.0)),
    };
    StandardMaterial {
        base_color: base,
        emissive,
        perceptual_roughness: 0.15,
        reflectance: 0.6,
        ..default()
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<LampView>()
        .add_systems(Update, present_lamps.after(super::sync_world_cars));
}

/// Body extent of a car in its root frame, wheels excluded.
pub(super) fn body_extent(world: &World, root: Entity) -> Option<(Vec3, Vec3)> {
    let root_inverse = world.get::<GlobalTransform>(root)?.affine().inverse();
    let mut lows = Vec3::splat(f32::INFINITY);
    let mut highs = Vec3::splat(f32::NEG_INFINITY);
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if world.get::<LampLens>(entity).is_some() || world.get::<super::Overlay>(entity).is_some()
        {
            continue;
        }
        let (Some(aabb), Some(global)) = (
            world.get::<Aabb>(entity),
            world.get::<GlobalTransform>(entity),
        ) else {
            continue;
        };
        let name = world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_ascii_lowercase());
        if name.is_some_and(|name| name.contains("wheel")) {
            continue;
        }
        let to_root = root_inverse * global.affine();
        for x in [aabb.min().x, aabb.max().x] {
            for y in [aabb.min().y, aabb.max().y] {
                for z in [aabb.min().z, aabb.max().z] {
                    let point = to_root.transform_point3(Vec3::new(x, y, z));
                    lows = lows.min(point);
                    highs = highs.max(point);
                }
            }
        }
    }
    (lows.is_finite() && highs.is_finite() && (highs - lows).min_element() > 0.2)
        .then_some((lows, highs))
}

/// Body vertices in the root frame (wheels, lenses and overlays excluded),
/// for snapping lamps and plates onto the real front and rear surfaces.
pub(super) fn body_points(world: &World, root: Entity) -> Vec<Vec3> {
    let Some(root_inverse) = world
        .get::<GlobalTransform>(root)
        .map(|global| global.affine().inverse())
    else {
        return Vec::new();
    };
    let meshes = world.resource::<Assets<Mesh>>();
    let mut points = Vec::new();
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if world.get::<LampLens>(entity).is_some() || world.get::<super::Overlay>(entity).is_some()
        {
            continue;
        }
        if world
            .get::<Name>(entity)
            .is_some_and(|name| name.as_str().to_ascii_lowercase().contains("wheel"))
        {
            continue;
        }
        let (Some(mesh), Some(global)) = (
            world
                .get::<Mesh3d>(entity)
                .and_then(|handle| meshes.get(&handle.0)),
            world.get::<GlobalTransform>(entity),
        ) else {
            continue;
        };
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            continue;
        };
        let to_root = root_inverse * global.affine();
        points.extend(
            positions
                .iter()
                .map(|position| to_root.transform_point3(Vec3::from_array(*position))),
        );
    }
    points
}

/// Move a point at the front (−Z) or rear face onto the body: the outermost
/// vertex within `reach` of its height and side position, plus `gap`.
pub(crate) fn snap_to_body(points: &[Vec3], at: Vec3, front: bool, reach: f32, gap: f32) -> Vec3 {
    let near = points
        .iter()
        .filter(|point| (point.x - at.x).abs() < reach && (point.y - at.y).abs() < reach);
    let face = if front {
        near.map(|point| point.z).reduce(f32::min)
    } else {
        near.map(|point| point.z).reduce(f32::max)
    };
    match face {
        Some(z) if front => Vec3::new(at.x, at.y, z - gap),
        Some(z) => Vec3::new(at.x, at.y, z + gap),
        None => at,
    }
}

/// Lens centres in the root frame: front faces −Z.
pub(crate) fn lens_points(lows: Vec3, highs: Vec3) -> [(Vec3, Vec3); 4] {
    let half_width = (highs.x - lows.x) * 0.5;
    let middle_x = (highs.x + lows.x) * 0.5;
    let height = highs.y - lows.y;
    let front_y = lows.y + height * 0.42;
    let rear_y = lows.y + height * 0.5;
    Corner::ALL.map(|corner| {
        let side = if corner.left() { -1.0 } else { 1.0 };
        // The extent includes the mirrors: lamps stay well inside it.
        let x = middle_x + side * half_width * 0.55;
        let signal_x = middle_x + side * half_width * 0.72;
        let (y, z) = if corner.front() {
            (front_y, lows.z - 0.01)
        } else {
            (rear_y, highs.z + 0.01)
        };
        (Vec3::new(x, y, z), Vec3::new(signal_x, y, z))
    })
}

#[derive(Component)]
struct LampLens;

/// Which glass a lens has when it is off.
#[derive(Clone, Copy)]
enum Lens {
    Front,
    Rear,
    Signal,
}

fn present_lamps(world: &mut World) {
    let seconds = world.resource::<Time<Real>>().elapsed_secs_f64();
    let blink = blink_lit(seconds);
    let vehicles: Vec<(NetId, VehicleLights, Vec3)> = world
        .resource::<VehicleFrame>()
        .0
        .iter()
        .map(|vehicle| {
            (
                vehicle.id,
                vehicle.lights,
                Vec3::from_array(vehicle.pose.position),
            )
        })
        .collect();
    let local = world
        .resource::<ClientWorld>()
        .identity
        .as_ref()
        .map(|identity| identity.player);
    // The car the local player sits in hears its own relay.
    let own_car = world
        .resource::<VehicleFrame>()
        .0
        .iter()
        .find(|vehicle| local.is_some() && vehicle.occupants.contains(&local))
        .map(|vehicle| vehicle.id);
    let mut sounds: Vec<(oren_audio::WeaponCue, [f32; 3])> = Vec::new();
    let broken: BTreeMap<NetId, [bool; 4]> = world
        .resource::<ClientWorld>()
        .vehicle_damage
        .iter()
        .map(|(id, state)| (*id, [0, 1, 2, 3].map(|index| state.light_broken(index))))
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
    let camera = world
        .query_filtered::<&GlobalTransform, With<Camera3d>>()
        .iter(world)
        .next()
        .map(GlobalTransform::translation);
    world.resource_scope(|world, mut view: Mut<LampView>| {
        let blink_edge = view.last_blink != blink;
        view.last_blink = blink;
        if blink_edge
            && let Some((_, lights, at)) = vehicles.iter().find(|(id, _, _)| Some(*id) == own_car)
            && (lights.left_blinks() || lights.right_blinks())
        {
            let cue = if blink {
                oren_audio::WeaponCue::RelayOn
            } else {
                oren_audio::WeaponCue::RelayOff
            };
            sounds.push((cue, at.to_array()));
        }
        // Shared lens mesh and one material per glow.
        if view.materials.is_none() {
            let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
            let mut table = BTreeMap::new();
            for glow in [
                Glow::Off,
                Glow::Headlight,
                Glow::HighBeam,
                Glow::Tail,
                Glow::Stop,
                Glow::Signal,
                Glow::Reverse,
            ] {
                table.insert(glow_code(glow), materials.add(material_for(glow, false)));
            }
            table.insert(100, materials.add(material_for(Glow::Off, true)));
            // A switched-off rear lamp is dark red glass.
            table.insert(
                101,
                materials.add(StandardMaterial {
                    base_color: Color::srgb(0.35, 0.04, 0.03),
                    perceptual_roughness: 0.15,
                    reflectance: 0.6,
                    ..default()
                }),
            );
            view.materials = Some(table);
            view.lens = Some(
                world
                    .resource_mut::<Assets<Mesh>>()
                    .add(Cuboid::new(1.0, 1.0, 0.04)),
            );
        }
        let Some(lens) = view.lens.clone() else {
            return;
        };
        let materials = view.materials.clone().unwrap_or_default();
        let material = |glow: Glow, lens: Lens| {
            let code = match (glow, lens) {
                (Glow::Off, Lens::Signal) => 100,
                (Glow::Off, Lens::Rear) => 101,
                _ => glow_code(glow),
            };
            materials.get(&code).cloned().unwrap_or_default()
        };
        // Forget cars that left or were rebuilt (their children went with them).
        view.cars.retain(|id, car| {
            ready
                .iter()
                .any(|(ready_id, root)| ready_id == id && *root == car.root)
        });
        for (id, root) in &ready {
            if view.cars.contains_key(id) {
                continue;
            }
            let Some((lows, highs)) = body_extent(world, *root) else {
                continue;
            };
            let width = highs.x - lows.x;
            let lens_size = Vec3::new(width * 0.12, (highs.y - lows.y) * 0.07, 1.0);
            let signal_size = Vec3::new(width * 0.05, lens_size.y, 1.0);
            let surface = body_points(world, *root);
            let points = lens_points(lows, highs).map(|(main, signal)| {
                let front = main.z < (lows.z + highs.z) * 0.5;
                (
                    snap_to_body(&surface, main, front, 0.08, 0.01),
                    snap_to_body(&surface, signal, front, 0.06, 0.01),
                )
            });
            let mut lenses = Vec::with_capacity(4);
            for (corner, (main_at, signal_at)) in points.into_iter().enumerate() {
                let main_lens = if corner < 2 { Lens::Front } else { Lens::Rear };
                let main = world
                    .spawn((
                        LampLens,
                        super::Overlay,
                        Name::new("vehicle-lamp"),
                        Mesh3d(lens.clone()),
                        MeshMaterial3d(material(Glow::Off, main_lens)),
                        Transform::from_translation(main_at).with_scale(lens_size),
                        Visibility::Hidden,
                        bevy::light::NotShadowCaster,
                        ChildOf(*root),
                    ))
                    .id();
                let signal = world
                    .spawn((
                        LampLens,
                        super::Overlay,
                        Name::new("vehicle-signal"),
                        Mesh3d(lens.clone()),
                        MeshMaterial3d(material(Glow::Off, Lens::Signal)),
                        Transform::from_translation(signal_at).with_scale(signal_size),
                        Visibility::Hidden,
                        bevy::light::NotShadowCaster,
                        ChildOf(*root),
                    ))
                    .id();
                lenses.push((main, signal));
            }
            let spots = [0, 1].map(|corner| {
                world
                    .spawn((
                        Name::new("vehicle-headlight"),
                        SpotLight {
                            color: Color::srgb(1.0, 0.96, 0.88),
                            intensity: 0.0,
                            range: LOW_BEAM_RANGE_M,
                            radius: 0.05,
                            inner_angle: 14.0_f32.to_radians(),
                            outer_angle: 32.0_f32.to_radians(),
                            shadow_maps_enabled: false,
                            ..default()
                        },
                        Transform::from_translation(points[corner].0 - Vec3::Z * 0.05)
                            .looking_to(Vec3::new(0.0, -0.1, -1.0), Vec3::Y),
                        Visibility::Hidden,
                        ChildOf(*root),
                    ))
                    .id()
            });
            let Ok(lenses) = <[(Entity, Entity); 4]>::try_from(lenses) else {
                continue;
            };
            view.cars.insert(
                *id,
                CarLamps {
                    root: *root,
                    lenses,
                    spots,
                    shown: [(Glow::Off, Glow::Off); 4],
                    horn: false,
                },
            );
        }
        // Nearest cars with headlights on get real spot lights.
        let mut lit: Vec<(f32, NetId)> = vehicles
            .iter()
            .filter(|(_, lights, _)| lights.beam() != HeadlightBeam::Off)
            .filter_map(|(id, _, at)| {
                let distance = camera.map_or(0.0, |camera| camera.distance(*at));
                (distance < LIGHT_DISTANCE_M).then_some((distance, *id))
            })
            .collect();
        lit.sort_by(|a, b| a.0.total_cmp(&b.0));
        lit.truncate(
            world
                .get_resource::<crate::graphics_view::LampBudget>()
                .map_or(LIT_CARS, |budget| budget.0),
        );
        for (id, car) in &mut view.cars {
            let Some((_, lights, car_at)) = vehicles.iter().find(|(vehicle, _, _)| vehicle == id)
            else {
                continue;
            };
            if lights.horn() && !car.horn {
                sounds.push((oren_audio::WeaponCue::Horn, car_at.to_array()));
            }
            car.horn = lights.horn();
            let broken = broken.get(id).copied().unwrap_or([false; 4]);
            for corner in Corner::ALL {
                let index = corner.index();
                let wanted = corner_glow(*lights, index, broken[index], blink);
                if car.shown[index] == wanted {
                    continue;
                }
                car.shown[index] = wanted;
                let (main, signal) = car.lenses[index];
                let main_lens = if corner.front() {
                    Lens::Front
                } else {
                    Lens::Rear
                };
                if let Some(mut handle) = world.get_mut::<MeshMaterial3d<StandardMaterial>>(main) {
                    handle.0 = material(wanted.0, main_lens);
                }
                if let Some(mut handle) = world.get_mut::<MeshMaterial3d<StandardMaterial>>(signal)
                {
                    handle.0 = material(wanted.1, Lens::Signal);
                }
                // A dark lens is not drawn: the model's own lamp glass shows.
                for (lens, glow) in [(main, wanted.0), (signal, wanted.1)] {
                    if let Some(mut visibility) = world.get_mut::<Visibility>(lens) {
                        *visibility = if glow == Glow::Off {
                            Visibility::Hidden
                        } else {
                            Visibility::Inherited
                        };
                    }
                }
            }
            let casting = lit.iter().any(|(_, lit_id)| lit_id == id);
            for (corner, spot) in car.spots.iter().enumerate() {
                let on = casting && !broken[corner];
                let (lumens, range) = match lights.beam() {
                    HeadlightBeam::High => (HIGH_BEAM_LUMENS, HIGH_BEAM_RANGE_M),
                    _ => (LOW_BEAM_LUMENS, LOW_BEAM_RANGE_M),
                };
                if let Some(mut light) = world.get_mut::<SpotLight>(*spot) {
                    let intensity = if on { lumens } else { 0.0 };
                    if light.intensity != intensity || light.range != range {
                        light.intensity = intensity;
                        light.range = range;
                        // High beam reaches up and further.
                        light.outer_angle = if lights.beam() == HeadlightBeam::High {
                            40.0_f32.to_radians()
                        } else {
                            32.0_f32.to_radians()
                        };
                    }
                }
                if let Some(mut visibility) = world.get_mut::<Visibility>(*spot) {
                    let wanted = if on {
                        Visibility::Inherited
                    } else {
                        Visibility::Hidden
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
