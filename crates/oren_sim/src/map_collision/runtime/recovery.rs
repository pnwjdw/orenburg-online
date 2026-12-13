//! Candidate points come exclusively from installed, material-verified faces.
//! The winning capsule still has to pass the ordinary destination physics query.
use super::{MapArrival, MapTerrain, Pending, Target, validate_placement};
use crate::{SimError, arena::InstalledArena};
use avian3d::prelude::{Collider, Position, Rotation, Sensor, SpatialQuery, SpatialQueryFilter};
use bevy_ecs::{entity::Entity, system::RunSystemOnce, world::World};
use bevy_math::{Dir3, Quat, Vec3};
use oren_characters::sim::CharacterDefinition;
use oren_mapgen::material::MapMaterial;

#[derive(Clone, Copy)]
struct Candidate {
    collider: Entity,
    ground: Vec3,
    material: MapMaterial,
    rank: u8,
    distance: f32,
}

const MAX_CANDIDATES: usize = 96;

fn order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    a.rank
        .cmp(&b.rank)
        .then_with(|| a.distance.total_cmp(&b.distance))
        .then_with(|| a.ground.x.total_cmp(&b.ground.x))
        .then_with(|| a.ground.z.total_cmp(&b.ground.z))
        .then_with(|| a.ground.y.total_cmp(&b.ground.y))
}

fn trim(result: &mut Vec<Candidate>) {
    if result.len() > MAX_CANDIDATES {
        result.select_nth_unstable_by(MAX_CANDIDATES, order);
        result.truncate(MAX_CANDIDATES);
    }
}

fn nearest_on_edge(origin: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let edge = (b - a).with_y(0.0);
    let span = edge.length_squared();
    if span < 1e-8 {
        return a;
    }
    a.lerp(b, ((origin - a).dot(edge) / span).clamp(0.0, 1.0))
}

fn candidates(world: &mut World, origin: Vec3, only: Option<Entity>, car: bool) -> Vec<Candidate> {
    // Keep at most two short lists even with all 3×3 nearby city chunks installed.
    let mut result = Vec::with_capacity(MAX_CANDIDATES * 2);
    let mut terrain = world.query::<(Entity, &MapTerrain, &Position, &Collider)>();
    for (collider, surface, position, shape) in terrain.iter(world) {
        if only.is_some_and(|id| id != collider) {
            continue;
        }
        let Some(mesh) = shape.shape_scaled().as_trimesh() else {
            continue;
        };
        for (face, triangle) in mesh.triangles().enumerate() {
            let Some(material) = surface.material_at(face) else {
                continue;
            };
            let rank = match material {
                MapMaterial::Road => 0,
                MapMaterial::Sidewalk if !car => 1,
                MapMaterial::Terrain | MapMaterial::Green if !car => 2,
                _ => continue,
            };
            let [a, b, c] = [triangle.a, triangle.b, triangle.c].map(|p| position.0 + p);
            let centre = (a + b + c) / 3.0;
            let distance = |p: Vec3| (p - origin).with_y(0.0).length_squared();
            let nearest = [(a, b), (b, c), (c, a)].map(|(a, b)| nearest_on_edge(origin, a, b));
            let edge = nearest
                .into_iter()
                .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
                .unwrap_or(centre);
            // Stay inside the facet, including at a sidewalk seam or a signed tile edge.
            let inset = edge.lerp(centre, 0.5 / edge.distance(centre).max(0.5));
            for ground in [inset, centre] {
                if ground.y <= 0.0 || !ground.is_finite() {
                    continue;
                }
                let distance = distance(ground);
                if only.is_some() && distance > 180.0_f32.powi(2) {
                    continue;
                }
                result.push(Candidate {
                    collider,
                    ground,
                    material,
                    rank,
                    distance,
                });
                if result.len() == MAX_CANDIDATES * 2 {
                    trim(&mut result);
                }
            }
        }
    }
    trim(&mut result);
    result.sort_unstable_by(order);
    result
}

fn city(
    world: &mut World,
    origin: Vec3,
    actor: Option<Entity>,
    only: Option<Entity>,
    capsule: &Collider,
) -> Result<Option<MapArrival>, SimError> {
    for point in candidates(world, origin, only, false) {
        let target = Target::new([point.ground.x, point.ground.z])?;
        let pending = Pending {
            actor,
            target,
            exact_y: None,
        };
        if let Some(arrival) = validate_placement(
            world,
            pending,
            point.collider,
            point.ground.y,
            point.material as u16,
            capsule,
        )? {
            return Ok(Some(arrival));
        }
    }
    Ok(None)
}

pub(super) fn hospital(
    world: &mut World,
    pending: Pending,
    collider: Entity,
    capsule: &Collider,
) -> Result<Option<MapArrival>, SimError> {
    let [x, z] = pending.target.xz;
    city(
        world,
        Vec3::new(x, 0.0, z),
        pending.actor,
        Some(collider),
        capsule,
    )
}

fn arena_points(arena: &InstalledArena, origin: Vec3, fallback: Vec3, spacing: f32) -> Vec<Vec3> {
    let Some(floor) = arena
        .definition
        .boxes
        .iter()
        .find(|body| body.name == "floor")
    else {
        return Vec::new();
    };
    let floor_at = Vec3::from_array(floor.position);
    let floor_top = floor_at.y + floor.size[1] * 0.5;
    let mut points = Vec::new();
    for target in [origin, fallback] {
        let start = points.len();
        for x in -5..=5 {
            for z in -5..=5 {
                let ground = target.with_y(floor_top)
                    + Vec3::new(x as f32 * spacing, 0.0, z as f32 * spacing);
                let delta = (ground - floor_at).abs();
                if delta.x + 0.5 < floor.size[0] * 0.5 && delta.z + 0.5 < floor.size[2] * 0.5 {
                    points.push(ground);
                }
            }
        }
        points[start..].sort_by(|a, b| {
            a.distance_squared(target)
                .total_cmp(&b.distance_squared(target))
        });
        if target == fallback {
            break;
        }
    }
    points
}

pub(crate) fn vehicle_points(world: &mut World, origin: Vec3, fallback: Vec3) -> Vec<Vec3> {
    if let Some(arena) = world.get_resource::<InstalledArena>() {
        return arena_points(arena, origin, fallback, 2.8);
    }
    candidates(world, origin, None, true)
        .into_iter()
        .map(|point| point.ground)
        .collect()
}

pub(crate) fn pedestrian(
    world: &mut World,
    actor: Entity,
    origin: Vec3,
    spawn: Vec3,
) -> Result<Option<Vec3>, SimError> {
    let definition = world.resource::<CharacterDefinition>();
    let capsule = definition.capsule(false)?;
    let half_height = definition.height * 0.5 + definition.skin_width;
    let Some(arena) = world.get_resource::<InstalledArena>() else {
        return Ok(city(world, origin, Some(actor), None, &capsule)?
            .map(|arrival| Vec3::from_array(arrival.position)));
    };
    let points = arena_points(arena, origin, spawn, definition.radius * 2.0 + 0.2);
    // Geometry can change on a live reload. Reject stale or missing support even in the arena.
    let mut bodies =
        world.query_filtered::<Entity, bevy_ecs::query::With<crate::arena::ArenaBody>>();
    let floor = bodies
        .iter(world)
        .find(|&id| crate::arena::body_name(world, id) == Some("floor"));
    let Some(floor) = floor else {
        return Ok(None);
    };
    world
        .run_system_once(
            move |query: SpatialQuery,
                  solids: bevy_ecs::prelude::Query<
                (Entity, &Collider, &Position, &Rotation),
                bevy_ecs::query::Without<Sensor>,
            >| {
                let filter = SpatialQueryFilter::default().with_excluded_entities([actor]);
                points.iter().copied().find_map(|ground| {
                    let centre = ground + Vec3::Y * half_height;
                    let hit =
                        query.cast_ray(centre, Dir3::NEG_Y, half_height + 0.01, true, &filter)?;
                    if hit.entity != floor
                        || (hit.distance - half_height).abs() > 0.005
                        || hit.normal.y < 0.99
                    {
                        return None;
                    }
                    let blocked = solids.iter().any(|(id, body, position, rotation)| {
                        id != actor
                            && avian3d::collision::collider::contact_query::intersection_test(
                                &capsule,
                                centre,
                                Quat::IDENTITY,
                                body,
                                position.0,
                                rotation.0,
                            )
                            .unwrap_or(true)
                    });
                    (!blocked).then_some(centre)
                })
            },
        )
        .map_err(|_| SimError::Invariant("recovery arena query"))
}
