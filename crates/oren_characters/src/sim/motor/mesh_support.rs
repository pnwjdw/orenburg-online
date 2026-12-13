use avian3d::{
    parry::{
        bounding_volume::Aabb,
        math::Pose,
        query::{ShapeCastOptions, cast_shapes},
        shape::{Ball, TriMesh},
    },
    prelude::ShapeHitData,
};
use bevy_math::{Quat, Vec3};

// A support farther below the edge is a drop, even if a long step probe
// could query it. The original obstruction still limits capsule movement.
const EDGE_GAP_M: f32 = 0.025;

pub(super) fn beside_edge(
    mesh: &TriMesh,
    (mesh_origin, mesh_rotation): (Vec3, Quat),
    (sphere_center, radius): (Vec3, f32),
    first: ShapeHitData,
    min_up: f32,
    distance: f32,
) -> Option<ShapeHitData> {
    let inverse = mesh_rotation.inverse();
    let center = inverse * (sphere_center - mesh_origin);
    let down = inverse * Vec3::NEG_Y;
    let reach = distance.min(first.distance + EDGE_GAP_M);
    let end = center + down * reach;
    let extents = Vec3::splat(radius);
    let range = Aabb::new(center.min(end) - extents, center.max(end) + extents);
    let ball = Ball::new(radius);
    let start = Pose::from_translation(center);
    let options = ShapeCastOptions {
        max_time_of_impact: reach,
        stop_at_penetration: false,
        compute_impact_geometry_on_penetration: true,
        ..Default::default()
    };
    let mut best: Option<(u32, ShapeHitData)> = None;
    for id in mesh.bvh().intersect_aabb(&range) {
        let triangle = mesh.triangle(id);
        let Ok(Some(hit)) = cast_shapes(
            &Pose::IDENTITY,
            Vec3::ZERO,
            &triangle,
            &start,
            down,
            &ball,
            options,
        ) else {
            continue;
        };
        let distance = hit.time_of_impact;
        let normal = mesh_rotation * hit.normal1;
        if !normal.is_finite() || normal.y < min_up || !(first.distance..=reach).contains(&distance)
        {
            continue;
        }
        if best
            .is_some_and(|(previous, candidate)| (candidate.distance, previous) <= (distance, id))
        {
            continue;
        }
        best = Some((
            id,
            ShapeHitData {
                entity: first.entity,
                distance,
                point1: mesh_origin + mesh_rotation * hit.witness1,
                point2: sphere_center + mesh_rotation * hit.witness2 - Vec3::Y * distance,
                normal1: normal,
                normal2: mesh_rotation * hit.normal2,
            },
        ));
    }
    best.map(|(_, hit)| hit)
}
