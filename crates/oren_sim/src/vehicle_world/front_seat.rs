//! Grounded approaches to the measured front seating positions.

use avian3d::{
    parry::{math::Pose, query::intersection_test, shape::Triangle},
    prelude::{
        Collider, Position, RayHitData, RigidBody, Rotation, Sensor, ShapeCastConfig, SpatialQuery,
        SpatialQueryFilter,
    },
};
use bevy_ecs::prelude::*;
use bevy_math::{Dir3, Quat, Vec3};
use oren_vehicles::FrontSeats;

const MAX_APPROACH_M: f32 = 2.0;
const MIN_FLOOR_UP: f32 = 0.92;
const CONTACT_CLEARANCE_M: f32 = 0.02;
const SWEEP_TOLERANCE_M: f32 = 0.001;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrontSeat {
    Driver,
    Passenger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Enter,
    Exit,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CabinPose {
    pub entity: Entity,
    pub origin: Vec3,
    pub rotation: Quat,
    pub bounds: [Vec3; 2],
    pub velocity: Vec3,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StandingPlayer {
    pub entity: Entity,
    pub centre: Vec3,
    pub radius: f32,
    pub height: f32,
    pub step_height: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SeatApproach {
    /// Standing capsule centre beside the door; the approach sweeps to this point.
    pub doorway: Vec3,
    /// Authored seat reference in the vehicle coordinate system.
    pub local_hip: Vec3,
    /// Index of the front door on this side (0 left, 1 right).
    pub door: usize,
}

pub(super) fn choose(
    In((body, player, seats, seat, access)): In<(
        CabinPose,
        StandingPlayer,
        FrontSeats,
        FrontSeat,
        Access,
    )>,
    spatial: SpatialQuery,
    objects: Query<(Has<Sensor>, Option<&RigidBody>), With<Collider>>,
    geometry: Query<(&Collider, &Position, &Rotation)>,
) -> Option<SeatApproach> {
    const STOPPED_MPS: f32 = 5.0 / 3.6;
    if body.velocity.length() >= STOPPED_MPS || (body.rotation * Vec3::Y).y < 0.9 {
        return None;
    }
    let supports = [
        Some(Vec3::from_array(seats.driver)),
        seats.passenger.map(Vec3::from_array),
    ];
    let wanted = match seat {
        FrontSeat::Driver => 0,
        FrontSeat::Passenger => 1,
    };
    let local_hip = supports[wanted]?;
    let size = player.height - 2.0 * player.radius;
    let capsule = Collider::capsule(player.radius, size);
    let ground_filter = SpatialQueryFilter::from_excluded_entities([body.entity, player.entity]);
    let filter = if access == Access::Exit {
        ground_filter.clone()
    } else {
        SpatialQueryFilter::from_excluded_entities([player.entity])
    };
    let accepts = |entity| objects.get(entity).is_ok_and(|(sensor, _)| !sensor);
    let mut rising_exits = [None; 2];
    for door in [wanted, 1 - wanted] {
        let Some(inner) = supports[door] else {
            continue;
        };
        let margin = player.radius + 0.14;
        let outside = if door == 0 {
            body.bounds[0].x - margin
        } else {
            body.bounds[1].x + margin
        };
        let local = Vec3::new(outside, 0.0, inner.z);
        let probe = body.origin + body.rotation * local;
        let start = probe + 1.3 * Vec3::Y;
        let Some(floor) =
            spatial.cast_ray_predicate(start, Dir3::NEG_Y, 2.6, true, &ground_filter, &accepts)
        else {
            continue;
        };
        if floor.normal.y < MIN_FLOOR_UP
            || !objects
                .get(floor.entity)
                .is_ok_and(|(_, body)| body == Some(&RigidBody::Static))
        {
            continue;
        }
        let doorway = (start - floor.distance * Vec3::Y)
            + (0.5 * player.height + CONTACT_CLEARANCE_M) * Vec3::Y;
        let delta = doorway - player.centre;
        if delta.length() > MAX_APPROACH_M
            || (access == Access::Enter && delta.y.abs() > player.step_height)
        {
            continue;
        }
        let hit = Dir3::new_and_length(delta)
            .ok()
            .and_then(|(direction, distance)| {
                spatial
                    .cast_shape_predicate(
                        &capsule,
                        player.centre,
                        Quat::IDENTITY,
                        direction,
                        &ShapeCastConfig {
                            max_distance: distance,
                            ignore_origin_penetration: true,
                            ..Default::default()
                        },
                        &filter,
                        &accepts,
                    )
                    .filter(|hit| {
                        !hit.distance.is_finite() || hit.distance < distance - SWEEP_TOLERANCE_M
                    })
            });
        let route = SeatApproach {
            doorway,
            local_hip,
            door,
        };
        let Some(hit) = hit else { return Some(route) };
        if access == Access::Exit && hit.entity == floor.entity {
            rising_exits[door] = Some((route, floor));
        }
    }
    let space = ExitSpace {
        spatial: &spatial,
        filter: &filter,
        accepts: &accepts,
        capsule: &capsule,
    };
    [wanted, 1 - wanted].into_iter().find_map(|door| {
        let (route, floor) = rising_exits[door]?;
        let mesh = geometry.get(floor.entity).ok()?;
        space
            .can_rise(player, route.doorway, floor, mesh)
            .then_some(route)
    })
}

struct ExitSpace<'a, 'w, 's> {
    spatial: &'a SpatialQuery<'w, 's>,
    filter: &'a SpatialQueryFilter,
    accepts: &'a dyn Fn(Entity) -> bool,
    capsule: &'a Collider,
}

impl ExitSpace<'_, '_, '_> {
    fn can_rise(
        &self,
        player: StandingPlayer,
        doorway: Vec3,
        floor: RayHitData,
        mesh: (&Collider, &Position, &Rotation),
    ) -> bool {
        let start = player.centre + Vec3::Y * 1.3;
        let Some(under_seat) = self.spatial.cast_ray_predicate(
            start,
            Dir3::NEG_Y,
            2.6,
            true,
            self.filter,
            self.accepts,
        ) else {
            return false;
        };
        let height = start.y - under_seat.distance;
        if under_seat.entity != floor.entity
            || under_seat.normal.y < MIN_FLOOR_UP
            || height <= player.centre.y - player.height * 0.5
            || !self.overlaps(player.centre).eq([floor.entity])
            || !can_separate_upward(player, mesh, self.capsule)
        {
            return false;
        }
        let raised_y = doorway
            .y
            .max(height + player.height * 0.5 + CONTACT_CLEARANCE_M);
        let raised = Vec3::new(player.centre.x, raised_y, player.centre.z);
        let rise = raised_y - player.centre.y;
        rise > 0.0
            && rise <= player.step_height
            && rise + raised.distance(doorway) <= MAX_APPROACH_M
            && self.overlaps(raised).next().is_none()
            && self.overlaps(doorway).next().is_none()
            && self.clear(player.centre, raised, true)
            && self.clear(raised, doorway, false)
    }

    fn overlaps(&self, point: Vec3) -> impl Iterator<Item = Entity> + '_ {
        self.spatial
            .shape_intersections(self.capsule, point, Quat::IDENTITY, self.filter)
            .into_iter()
            .filter(|entity| (self.accepts)(*entity))
    }

    fn clear(&self, start: Vec3, end: Vec3, ignore_origin_penetration: bool) -> bool {
        Dir3::new_and_length(end - start)
            .ok()
            .is_some_and(|(direction, distance)| {
                self.spatial
                    .cast_shape_predicate(
                        self.capsule,
                        start,
                        Quat::IDENTITY,
                        direction,
                        &ShapeCastConfig {
                            max_distance: distance,
                            ignore_origin_penetration,
                            ..Default::default()
                        },
                        self.filter,
                        self.accepts,
                    )
                    .is_none_or(|hit| hit.distance >= distance - SWEEP_TOLERANCE_M)
            })
    }
}

/// The initially intersecting tile can contain a wall as well as a floor.
/// The upward cast may ignore its origin penetration only when every touched
/// face lies below the lower capsule spine and faces the separating movement.
fn can_separate_upward(
    player: StandingPlayer,
    (collider, position, rotation): (&Collider, &Position, &Rotation),
    capsule: &Collider,
) -> bool {
    let Some(mesh) = collider.shape_scaled().as_trimesh() else {
        return false;
    };
    let half_size = Vec3::new(player.radius, player.height * 0.5, player.radius);
    let lower_spine = player.centre - (half_size.y - player.radius) * Vec3::Y;
    let min = player.centre - half_size;
    let max = player.centre + half_size;
    let capsule_pose = Pose::from_translation(player.centre);
    let mut touching = false;
    for face in mesh.triangles() {
        let [a, b, c] = [face.a, face.b, face.c].map(|point| rotation.0 * point + position.0);
        if a.max(b).max(c).cmplt(min).any() || a.min(b).min(c).cmpgt(max).any() {
            continue;
        }
        let triangle = Triangle::new(a, b, c);
        let Ok(hit) = intersection_test(
            &capsule_pose,
            capsule.shape_scaled().0.as_ref(),
            &Pose::IDENTITY,
            &triangle,
        ) else {
            return false;
        };
        if !hit.intersecting {
            continue;
        }
        touching = true;
        let Some(normal) = (b - a).cross(c - a).try_normalize() else {
            return false;
        };
        let up = if normal.y < 0.0 { -normal } else { normal };
        if up.y < MIN_FLOOR_UP || up.dot(lower_spine - a) <= 0.0 {
            return false;
        }
    }
    touching
}
