//! Support requires a real dry map face under the centre and all four corners.
//! Carrying uses a raised swept volume, so a clear endpoint behind a wall is insufficient.
use super::*;
use crate::map_collision::MapTerrain;
use avian3d::prelude::{ShapeCastConfig, SpatialQuery, SpatialQueryFilter};
use bevy_ecs::system::RunSystemOnce;
use bevy_math::Dir3;

fn probe_error<T>(_: T) -> SimError {
    SimError::Invariant("street object query")
}

fn shape(item: Object) -> Collider {
    let [x, y, z] = item.size;
    Collider::cuboid(x - 0.006, y - 0.006, z - 0.006)
}

/// Reserve enough distance for the motor to brake before a wall. While turning,
/// sweep the carried package too, not only the narrower player capsule.
pub(super) fn walking_clear(
    query: &SpatialQuery,
    actor: Entity,
    p: &PlayerSnapshot,
    item: Object,
    input: PlayerInput,
    def: &CharacterDefinition,
) -> bool {
    let m = input.movement;
    if m == [0.; 2] {
        return true;
    }
    let heading = if input.walk {
        input.view_yaw
    } else {
        input.view_yaw + (-m[0]).atan2(m[1])
    };
    let dt = 1. / oren_shared::SIMULATION_HZ as f32;
    let angle = (heading - p.body_yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    let turn = (if !input.walk && angle.abs() > 0.60 {
        20.
    } else {
        10.
    }) * dt;
    let direction =
        Quat::from_rotation_y(input.view_yaw) * Vec3::new(m[0], 0., -m[1]).normalize_or_zero();
    let yaw = p.body_yaw + angle.clamp(-turn, turn);
    let q = Quat::from_rotation_y(yaw);
    let speed = p.velocity[0].hypot(p.velocity[2]);
    let braking = speed * speed * def.stopping_seconds / (2. * def.run_speed);
    let target = Vec3::from_array(p.position)
        + Vec3::Y * 0.22
        + q * Vec3::NEG_Z * (p.capsule_radius + item.size[2] * 0.5 + 0.045)
        + direction * (braking + 2. * dt * speed + 0.025);
    let filter = SpatialQueryFilter::from_excluded_entities([actor]);
    clear(
        query,
        &filter,
        &shape(item),
        q,
        Vec3::from_array(item.position),
        target,
    )
}

fn clear(
    query: &SpatialQuery,
    filter: &SpatialQueryFilter,
    shape: &Collider,
    q: Quat,
    a: Vec3,
    b: Vec3,
) -> bool {
    if !query.shape_intersections(shape, b, q, filter).is_empty() {
        return false;
    }
    let Ok((dir, distance)) = Dir3::new_and_length(b - a) else {
        return true;
    };
    query
        .cast_shape_predicate(
            shape,
            a,
            q,
            dir,
            &ShapeCastConfig {
                max_distance: distance,
                ..Default::default()
            },
            filter,
            &|_| true,
        )
        .is_none_or(|hit| hit.distance >= distance - 0.001)
}

pub(super) fn ground(
    world: &mut World,
    item: Object,
    exclude: Option<Entity>,
) -> Result<Option<f32>, SimError> {
    world
        .run_system_once(
            move |query: SpatialQuery,
                  tiles: Query<(&MapTerrain, &Collider, &Position, &Rotation)>| {
                let filter = SpatialQueryFilter::from_excluded_entities(exclude);
                let q = Quat::from_rotation_y(item.yaw);
                let centre = Vec3::from_array(item.position).with_y(item.bottom());
                let [w, _, d] = item.size;
                let mut high = f32::NEG_INFINITY;
                let mut low = f32::INFINITY;
                for (u, v) in [
                    (0., 0.),
                    (-0.49, -0.49),
                    (-0.49, 0.49),
                    (0.49, -0.49),
                    (0.49, 0.49),
                ] {
                    let origin = centre + q * Vec3::new(w * u, 1.1, d * v);
                    let hit = query.cast_ray(origin, Dir3::NEG_Y, 2.4, true, &filter)?;
                    let (tile, collider, position, rotation) = tiles.get(hit.entity).ok()?;
                    if hit.normal.y < 0.92 {
                        return None;
                    }
                    tile.wheel_material(
                        collider,
                        position,
                        rotation,
                        origin,
                        Vec3::NEG_Y,
                        hit.distance,
                    )?;
                    let height = origin.y - hit.distance;
                    high = high.max(height);
                    low = low.min(height);
                }
                let bottom = high + 0.002;
                let placed = centre.with_y(bottom + item.size[1] * 0.5);
                if high - low > 0.06
                    || !query
                        .shape_intersections(&shape(item), placed, q, &filter)
                        .is_empty()
                {
                    return None;
                }
                Some(bottom)
            },
        )
        .map_err(probe_error)
}

pub(super) fn follows(query: &SpatialQuery, actor: Entity, start: Object, end: Object) -> bool {
    if start == end {
        return true;
    }
    let filter = SpatialQueryFilter::from_excluded_entities([actor]);
    clear(
        query,
        &filter,
        &shape(end),
        Quat::from_rotation_y(end.yaw),
        Vec3::from_array(start.position),
        Vec3::from_array(end.position),
    )
}

pub(super) fn route(
    world: &mut World,
    actor: Entity,
    body: Option<Entity>,
    from: Object,
    to: Object,
    bed: Option<cargo::Car>,
) -> Result<bool, SimError> {
    world
        .run_system_once(move |query: SpatialQuery| {
            let filter =
                SpatialQueryFilter::from_excluded_entities(Some(actor).into_iter().chain(body));
            let ordinary = from.position[1].max(to.position[1]) + 0.07;
            let height = bed.map_or(ordinary, |car| {
                ordinary.max(car.rail_height() + 0.5 * to.size[1] + 0.065)
            });
            let rotation = |o: Object| match (o.support, bed) {
                (Support::Bed { yaw, .. }, Some(car)) => car.rotation * Quat::from_rotation_y(yaw),
                _ => Quat::from_rotation_y(o.yaw),
            };
            let a = Vec3::from_array(from.position);
            let b = Vec3::from_array(to.position);
            let hull = shape(to);
            let from_q = rotation(from);
            let to_q = rotation(to);
            // Lift and lower in each support's orientation. A full-radius middle sweep
            // covers the footprint while turning the package in the hands.
            let diameter = to.size[0].hypot(to.size[2]);
            let turn = Collider::cuboid(diameter, to.size[1], diameter);
            clear(&query, &filter, &hull, from_q, a, a.with_y(height))
                && clear(
                    &query,
                    &filter,
                    &turn,
                    Quat::IDENTITY,
                    a.with_y(height),
                    b.with_y(height),
                )
                && clear(&query, &filter, &hull, to_q, b.with_y(height), b)
        })
        .map_err(probe_error)
}

pub(super) fn seat(
    world: &mut World,
    actor: Entity,
    body: Entity,
    p: &PlayerSnapshot,
    bench: Object,
) -> Result<bool, SimError> {
    let filter = SpatialQueryFilter::from_excluded_entities([actor, body]);
    let radius = p.capsule_radius;
    let standing = Vec3::from_array(p.position);
    let sitting = Vec3::from_array(bench.seat()) + Vec3::Y * radius;
    world
        .run_system_once(move |query: SpatialQuery| {
            let capsule = Collider::capsule(radius, 0.43);
            clear(
                &query,
                &filter,
                &capsule,
                Quat::IDENTITY,
                standing,
                sitting + Vec3::Y * 0.215,
            )
        })
        .map_err(probe_error)
}

pub(super) fn gate(
    world: &mut World,
    body: Entity,
    item: Object,
    actor: Entity,
    from: Vec3,
    target: f32,
) -> Result<bool, SimError> {
    world
        .run_system_once(move |query: SpatialQuery| {
            let filter = SpatialQueryFilter::from_excluded_entities([body]);
            let (pose, yaw) = item.pose();
            let q = Quat::from_rotation_y(yaw);
            let mut near = q.inverse() * (from - Vec3::from_array(pose));
            near.x = near.x.clamp(-item.size[0] * 0.5, item.size[0] * 0.5);
            near.y = 0.;
            near.z = 0.;
            let reach = Vec3::from_array(pose) + q * near;
            let reach_filter = SpatialQueryFilter::from_excluded_entities([actor, body]);
            if !clear(
                &query,
                &reach_filter,
                &Collider::sphere(0.04),
                Quat::IDENTITY,
                from,
                reach,
            ) {
                return false;
            }
            // Advance the outer edge by at most half the thickness per probe.
            let steps = (item.size[0] * std::f32::consts::PI / item.size[2]).ceil() as usize;
            let hull = shape(item);
            (1..=steps).all(|n| {
                let open = item.open + (target - item.open) * n as f32 / steps as f32;
                let (pos, rot) = Object { open, ..item }.pose();
                query
                    .shape_intersections(
                        &hull,
                        Vec3::from_array(pos),
                        Quat::from_rotation_y(rot),
                        &filter,
                    )
                    .is_empty()
            })
        })
        .map_err(probe_error)
}
