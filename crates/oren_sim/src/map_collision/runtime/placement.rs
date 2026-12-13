//! Independent conservative placement confirmation for the exact installed map mesh.

use super::PHYSICAL_RAY_TOLERANCE_M;
use avian3d::prelude::{Collider, Position, Rotation};
use bevy_ecs::entity::Entity;
use bevy_math::{DVec3, Quat, Vec3};

/// Only the single verified support mesh can be reconsidered. A separating
/// plane for every nearby triangle proves the complete capsule is disjoint.
/// Missing geometry or an inconclusive plane still leaves the Avian rejection.
pub(super) fn verified_clear_of_support(
    support: Entity,
    overlaps: &[Entity],
    capsule: &Collider,
    position: Vec3,
    geometry: Option<(&Collider, &Position, &Rotation)>,
) -> bool {
    if overlaps != [support] {
        return false;
    }
    let Some((terrain, origin, rotation)) = geometry else {
        return false;
    };
    if rotation.0 != Quat::IDENTITY {
        return false;
    }
    let (Some(mesh), Some(capsule)) = (
        terrain.shape_scaled().as_trimesh(),
        capsule.shape_scaled().as_capsule(),
    ) else {
        return false;
    };
    let centre = position.as_dvec3() - origin.0.as_dvec3();
    let a = centre + capsule.segment.a.as_dvec3();
    let b = centre + capsule.segment.b.as_dvec3();
    let inflated_radius = f64::from(capsule.radius) + f64::from(PHYSICAL_RAY_TOLERANCE_M);
    if !a.is_finite() || !b.is_finite() || !inflated_radius.is_finite() || capsule.radius <= 0.0 {
        return false;
    }
    let min = a.min(b) - DVec3::splat(inflated_radius);
    let max = a.max(b) + DVec3::splat(inflated_radius);

    mesh.triangles().all(|triangle| {
        let [p, q, r] = [triangle.a, triangle.b, triangle.c].map(|point| point.as_dvec3());
        let triangle_min = p.min(q).min(r);
        let triangle_max = p.max(q).max(r);
        if triangle_max.cmplt(min).any() || triangle_min.cmpgt(max).any() {
            return true;
        }

        // Every point in the triangle lies in this plane. Checking both spine
        // endpoints on the same side proves separation along the whole spine.
        let normal = (q - p).cross(r - p);
        let length = normal.length();
        if length == 0.0 || !length.is_finite() {
            return false;
        }
        let separation = inflated_radius * length;
        let first = normal.dot(a - p);
        let last = normal.dot(b - p);
        (first > separation && last > separation) || (first < -separation && last < -separation)
    })
}
