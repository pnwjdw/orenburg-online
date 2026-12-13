//! Presentation of authoritative vehicle damage: dents deform the body
//! meshes (always rebuilt from the original, so `/fix` restores exactly),
//! cracked glass whitens and broken glass is gone, detached panels vanish,
//! and the engine bay smokes or steams by its own causes.
use super::{VehicleView, WorldCars};
use crate::replication::ClientWorld;
use bevy::{camera::primitives::Aabb, math::Affine3A, mesh::VertexAttributeValues, prelude::*};
use oren_shared::{NetId, VehicleDamageState, VehicleDent};
use std::collections::BTreeMap;

/// A mesh of a car body and how it is shown now.
struct BodyMesh {
    entity: Entity,
    original: Handle<Mesh>,
    /// Mesh frame → root frame.
    to_root: Affine3A,
    glass: Option<usize>,
    material: Option<Handle<StandardMaterial>>,
}

/// What has been applied to one car.
struct Applied {
    root: Entity,
    revision: Option<u32>,
    meshes: Vec<BodyMesh>,
    /// Panes sharing one source material also share its cracked variant.
    cracked: BTreeMap<AssetId<StandardMaterial>, CrackedGlass>,
    /// Engine bay and exhaust area in the root frame.
    engine_bay: Vec3,
    smoke_clock: f32,
}

/// Damage presentation per vehicle, plus the smoke pool.
#[derive(Default, Resource)]
pub(crate) struct DamageView {
    cars: BTreeMap<NetId, Applied>,
    smoke: Vec<(Entity, f32, Vec3, bool)>,
    next_smoke: usize,
    materials: Option<[Handle<StandardMaterial>; 3]>,
}

struct CrackedGlass {
    material: Handle<StandardMaterial>,
    last_used: u32,
}

/// A loaded car: identity, model root and bound panel nodes.
type ReadyCar = (NetId, Entity, Option<[Option<Entity>; 6]>);

const SMOKE_POOL: usize = 48;
const SMOKE_SECONDS: f32 = 2.2;

pub(super) fn install(app: &mut App) {
    app.init_resource::<DamageView>()
        .add_systems(Update, present_damage.after(super::sync_world_cars));
}

/// Sounds of one impact: crunch or scrape by severity (bullets make their
/// own impact sound), then glass, a tyre and a falling part.
pub(crate) fn impact_cues(impact: &oren_shared::VehicleImpactNote) -> Vec<oren_audio::WeaponCue> {
    use oren_audio::WeaponCue;
    let mut cues = Vec::new();
    if !impact.bullet {
        cues.push(if impact.severity >= 6.0 {
            WeaponCue::Crash
        } else {
            WeaponCue::Scrape
        });
    }
    if impact.glass_broke {
        cues.push(WeaponCue::GlassShatter);
    }
    if impact.tire_burst {
        cues.push(WeaponCue::TireHiss);
    }
    if impact.part_detached {
        cues.push(WeaponCue::PartDrop);
    }
    cues
}

/// Displace a root-frame point by every dent around it.
pub(crate) fn dented(point: Vec3, dents: &[VehicleDent]) -> Vec3 {
    let mut moved = point;
    for dent in dents {
        let centre = Vec3::from_array(dent.point);
        let distance = point.distance(centre);
        if dent.radius <= 0.0 || distance >= dent.radius {
            continue;
        }
        let falloff = (1.0 - (distance / dent.radius).powi(2)).powi(2);
        moved += Vec3::from_array(dent.direction).normalize_or_zero() * dent.depth * falloff;
    }
    moved
}

/// Window slot of a glass mesh from its centre in the root frame (forward
/// is -Z): windscreen, rear window, left side, right side.
pub(crate) fn glass_slot(centre: Vec3, half_length: f32, half_width: f32) -> usize {
    let along = centre.z / half_length.max(0.1);
    let across = centre.x / half_width.max(0.1);
    if along.abs() >= across.abs() {
        if along < 0.0 { 0 } else { 1 }
    } else if across < 0.0 {
        2
    } else {
        3
    }
}

pub(super) fn is_glass(name: &str, material: Option<&StandardMaterial>) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("glass")
        || lower.contains("window")
        || lower.contains("windscreen")
        || material.is_some_and(|material| {
            matches!(
                material.alpha_mode,
                AlphaMode::Blend | AlphaMode::Premultiplied
            ) && material.base_color.alpha() < 0.9
        })
}

fn collect(world: &mut World, root: Entity) -> Option<Applied> {
    let root_inverse = world.get::<GlobalTransform>(root)?.affine().inverse();
    let mut meshes = Vec::new();
    let mut lows = Vec3::splat(f32::INFINITY);
    let mut highs = Vec3::splat(f32::NEG_INFINITY);
    let mut pending = vec![root];
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if world.get::<super::Overlay>(entity).is_some() {
            continue;
        }
        let Some(mesh) = world.get::<Mesh3d>(entity) else {
            continue;
        };
        let name = world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default();
        // Wheels turn and steer: they are never dented.
        if name.to_ascii_lowercase().contains("wheel") {
            continue;
        }
        let Some(global) = world.get::<GlobalTransform>(entity) else {
            continue;
        };
        let to_root = root_inverse * global.affine();
        if let Some(aabb) = world.get::<Aabb>(entity) {
            for corner in [aabb.min(), aabb.max()] {
                let point = to_root.transform_point3(Vec3::from(corner));
                lows = lows.min(point);
                highs = highs.max(point);
            }
        }
        let material = world
            .get::<MeshMaterial3d<StandardMaterial>>(entity)
            .map(|handle| handle.0.clone());
        let glass = material
            .as_ref()
            .and_then(|handle| world.resource::<Assets<StandardMaterial>>().get(handle))
            .map_or_else(
                || is_glass(&name, None),
                |material| is_glass(&name, Some(material)),
            );
        meshes.push(BodyMesh {
            entity,
            original: mesh.0.clone(),
            to_root,
            glass: glass.then_some(usize::MAX),
            material,
        });
    }
    if meshes.is_empty() || !lows.is_finite() || !highs.is_finite() {
        return None;
    }
    let half = (highs - lows) * 0.5;
    let middle = (highs + lows) * 0.5;
    // Assign windows once the body's extent is known.
    for mesh in &mut meshes {
        if mesh.glass.is_some() {
            let centre = mesh.to_root.transform_point3(Vec3::ZERO) - middle;
            mesh.glass = Some(glass_slot(centre, half.z, half.x));
        }
    }
    Some(Applied {
        root,
        revision: None,
        meshes,
        cracked: BTreeMap::new(),
        engine_bay: Vec3::new(
            middle.x,
            lows.y + (highs.y - lows.y) * 0.75,
            lows.z + half.z * 0.35,
        ),
        smoke_clock: 0.0,
    })
}

fn deform(
    meshes: &mut Assets<Mesh>,
    original: &Handle<Mesh>,
    to_root: Affine3A,
    dents: &[VehicleDent],
) -> Option<Handle<Mesh>> {
    let mut mesh = meshes.get(original)?.clone();
    let from_root = to_root.inverse();
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    else {
        return None;
    };
    let mut touched = false;
    for position in positions.iter_mut() {
        let local = Vec3::from_array(*position);
        let root = to_root.transform_point3(local);
        let moved = dented(root, dents);
        if moved != root {
            *position = from_root.transform_point3(moved).to_array();
            touched = true;
        }
    }
    touched.then(|| meshes.add(mesh))
}

fn present_glass(
    world: &mut World,
    mesh: &BodyMesh,
    condition: u8,
    revision: u32,
    cracked: &mut BTreeMap<AssetId<StandardMaterial>, CrackedGlass>,
) {
    if let Some(mut visibility) = world.get_mut::<Visibility>(mesh.entity) {
        *visibility = if condition == 0 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
    }
    let Some(original) = &mesh.material else {
        return;
    };
    if world
        .get::<MeshMaterial3d<StandardMaterial>>(mesh.entity)
        .is_none()
    {
        return;
    }
    // Broken panes are invisible and need no cracked material.
    let wanted = if (1..70).contains(&condition) {
        let variant = cracked.entry(original.id()).or_insert_with(|| {
            let mut assets = world.resource_mut::<Assets<StandardMaterial>>();
            let mut copy = assets.get(original).cloned().unwrap_or_default();
            copy.base_color = copy
                .base_color
                .mix(&Color::srgba(0.92, 0.94, 0.96, 0.85), 0.55);
            copy.perceptual_roughness = 0.8;
            CrackedGlass {
                material: assets.add(copy),
                last_used: revision,
            }
        });
        variant.last_used = revision;
        &variant.material
    } else {
        original
    };
    if let Some(mut material) = world.get_mut::<MeshMaterial3d<StandardMaterial>>(mesh.entity)
        && material.0 != *wanted
    {
        material.0 = wanted.clone();
    }
}

pub(super) fn present_damage(world: &mut World) {
    let dt = world.resource::<Time>().delta_secs().clamp(0.0, 0.1);
    let states: Vec<VehicleDamageState> = world
        .resource::<ClientWorld>()
        .vehicle_damage
        .values()
        .cloned()
        .collect();
    let ready: Vec<ReadyCar> = {
        let cars = world.resource::<WorldCars>();
        states
            .iter()
            .filter_map(|state| match cars.0.get(&state.vehicle) {
                Some(VehicleView::Ready { root, panels, .. }) => {
                    Some((state.vehicle, *root, Some(panels.entities())))
                }
                _ => None,
            })
            .collect()
    };
    sync_damage(world, dt, &states, &ready);
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass applies dents, glass, panels and engine smoke per car"
)]
fn sync_damage(world: &mut World, dt: f32, states: &[VehicleDamageState], ready: &[ReadyCar]) {
    world.resource_scope(|world, mut view: Mut<DamageView>| {
        if view.materials.is_none() {
            let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
            let mut smoke = |color: Color| {
                materials.add(StandardMaterial {
                    base_color: color,
                    unlit: true,
                    alpha_mode: AlphaMode::Blend,
                    ..default()
                })
            };
            view.materials = Some([
                smoke(Color::srgba(0.85, 0.85, 0.85, 0.28)),
                smoke(Color::srgba(0.08, 0.08, 0.08, 0.45)),
                smoke(Color::srgba(0.95, 0.97, 1.0, 0.22)),
            ]);
            let ball = world.resource_mut::<Assets<Mesh>>().add(Sphere::new(0.5));
            let first = view
                .materials
                .as_ref()
                .map(|all| all[0].clone())
                .unwrap_or_default();
            for _ in 0..SMOKE_POOL {
                let entity = world
                    .spawn((
                        Mesh3d(ball.clone()),
                        MeshMaterial3d(first.clone()),
                        Transform::from_scale(Vec3::ZERO),
                        Visibility::Hidden,
                        Name::new("vehicle-smoke"),
                    ))
                    .id();
                view.smoke.push((entity, f32::MAX, Vec3::ZERO, false));
            }
        }
        let DamageView {
            cars,
            smoke,
            next_smoke,
            materials,
        } = &mut *view;
        // Forget cars that are gone or rebuilt.
        cars.retain(|id, applied| {
            ready
                .iter()
                .any(|(car, root, _)| car == id && *root == applied.root)
        });
        for (id, root, panels) in ready {
            let Some(state) = states.iter().find(|state| state.vehicle == *id) else {
                continue;
            };
            if !cars.contains_key(id)
                && let Some(applied) = collect(world, *root)
            {
                cars.insert(*id, applied);
            }
            let Some(applied) = cars.get_mut(id) else {
                continue;
            };
            if applied.revision != Some(state.revision) {
                applied.revision = Some(state.revision);
                for mesh in &applied.meshes {
                    // Dents: rebuilt from the original every time.
                    let handle = if state.dents.is_empty() || mesh.glass.is_some() {
                        mesh.original.clone()
                    } else {
                        let mut assets = world.resource_mut::<Assets<Mesh>>();
                        deform(&mut assets, &mesh.original, mesh.to_root, &state.dents)
                            .unwrap_or_else(|| mesh.original.clone())
                    };
                    if let Some(mut current) = world.get_mut::<Mesh3d>(mesh.entity)
                        && current.0 != handle
                    {
                        current.0 = handle;
                    }
                    // Glass: cracked panes whiten, broken panes are gone.
                    if let Some(slot) = mesh.glass {
                        let condition = state.glass.get(slot).copied().unwrap_or(100);
                        present_glass(world, mesh, condition, state.revision, &mut applied.cracked);
                    }
                }
                // /fix can restore every pane without removing the vehicle.
                applied
                    .cracked
                    .retain(|_, variant| variant.last_used == state.revision);
                // Detached doors, hood and trunk are gone from the body.
                if let Some(panels) = panels {
                    for (index, entity) in panels.iter().enumerate() {
                        let Some(entity) = entity else {
                            continue;
                        };
                        let detached = state.parts.get(index).is_some_and(|part| *part == 0);
                        if let Some(mut visibility) = world.get_mut::<Visibility>(*entity) {
                            *visibility = if detached {
                                Visibility::Hidden
                            } else {
                                Visibility::Inherited
                            };
                        }
                    }
                }
            }
            // Smoke and steam by their own causes (§8): white below 400,
            // black below 250, steam from a broken radiator.
            let source = if state.engine < 250 {
                Some(1)
            } else if state.engine < 400 {
                Some(0)
            } else if state.radiator < 40 {
                Some(2)
            } else {
                None
            };
            applied.smoke_clock += dt;
            let interval = if state.engine < 250 { 0.08 } else { 0.18 };
            if let Some(kind) = source
                && applied.smoke_clock >= interval
            {
                applied.smoke_clock = 0.0;
                let origin = world
                    .get::<GlobalTransform>(applied.root)
                    .map(|global| global.transform_point(applied.engine_bay));
                if let Some(origin) = origin
                    && !smoke.is_empty()
                {
                    let index = *next_smoke % smoke.len();
                    *next_smoke = (index + 1) % smoke.len();
                    let entity = smoke[index].0;
                    smoke[index] = (entity, 0.0, origin, kind == 1);
                    if let Some(materials) = materials.clone()
                        && let Some(mut material) =
                            world.get_mut::<MeshMaterial3d<StandardMaterial>>(entity)
                    {
                        material.0 = materials[kind].clone();
                    }
                }
            }
        }
        // Impact sounds at the struck point of each loaded car.
        let impacts: Vec<_> = world
            .resource_mut::<ClientWorld>()
            .vehicle_impacts
            .drain(..)
            .collect();
        for (id, impact) in impacts {
            let Some(at) = cars
                .get(&id)
                .and_then(|applied| world.get::<GlobalTransform>(applied.root))
                .map(|root| {
                    root.transform_point(Vec3::from_array(impact.point))
                        .to_array()
                })
            else {
                continue;
            };
            for cue in impact_cues(&impact) {
                world
                    .resource_mut::<ClientWorld>()
                    .weapons
                    .push_sound(crate::weapon_view::SoundCue::at(cue, Some(at)));
            }
        }
        for slot in smoke.iter_mut() {
            if slot.1 < 1.0e6 {
                slot.1 += dt;
            }
            let (entity, age, origin, black) = *slot;
            let visible = age < SMOKE_SECONDS;
            if let Some(mut visibility) = world.get_mut::<Visibility>(entity) {
                *visibility = if visible {
                    Visibility::Visible
                } else {
                    Visibility::Hidden
                };
            }
            if visible && let Some(mut transform) = world.get_mut::<Transform>(entity) {
                let t = age / SMOKE_SECONDS;
                transform.translation = origin + Vec3::Y * (1.2 * age) + Vec3::X * (0.25 * t);
                transform.scale = Vec3::splat(if black {
                    0.35 + 1.1 * t
                } else {
                    0.25 + 0.9 * t
                });
            }
        }
    });
}
