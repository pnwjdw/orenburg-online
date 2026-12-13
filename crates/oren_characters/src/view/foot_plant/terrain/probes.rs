//! Read-only finite support tests over the actual sampled sole triangles.

use super::super::sole::SoleFoot;
use crate::{
    animation::terrain::TerrainConfig,
    view::{SurfaceQuery, SurfaceQueryError, SurfaceScene},
};
use bevy::{
    math::{DVec2, DVec3},
    prelude::*,
};
use oren_shared::{SurfaceBox, SurfaceKey, SurfaceSnapshot};

const EPS: f32 = 0.0001;
const CLIP_EPS: f64 = 1e-10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unsupported {
    Missing,
    Blocked,
    OutOfStepRange,
    MixedSupport,
    NonCoplanar,
    IncompleteCoverage,
    Occluded,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct StancePlane {
    pub key: SurfaceKey,
    pub point: Vec3,
    pub normal: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ClearanceSample {
    pub key: SurfaceKey,
    /// Index of the actual SoleTriangle; barycentric coordinates preserve its provenance.
    pub triangle: usize,
    pub barycentric: [f32; 3],
    pub foot_point: Vec3,
    pub surface_point: Vec3,
    pub normal: Vec3,
    pub signed_distance: f32,
    /// Positive means lift. Negative values are never an instruction to lower swing.
    pub vertical_correction: f32,
}

#[derive(Clone, Debug)]
pub(super) struct FootProbe {
    pub raw_hits: [SurfaceQuery; 4],
    pub stance: Option<StancePlane>,
    pub minimum: Option<ClearanceSample>,
    pub maximum_lift: Option<ClearanceSample>,
    pub unsupported: Option<Unsupported>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ProbeError {
    #[error("Нет согласованной геометрии поверхностей")]
    Unavailable,
    #[error("Некорректная геометрия подошвы")]
    InvalidSole,
    #[error("Некорректные параметры terrain: {0}")]
    InvalidConfig(String),
    #[error(transparent)]
    Query(#[from] SurfaceQueryError),
}

#[derive(Clone, Copy)]
struct ClipPoint {
    point: DVec3,
    barycentric: DVec3,
}
impl ClipPoint {
    fn xz(self) -> DVec2 {
        DVec2::new(self.point.x, self.point.z)
    }
    fn lerp(self, other: Self, fraction: f64) -> Self {
        Self {
            point: self.point.lerp(other.point, fraction),
            barycentric: self.barycentric.lerp(other.barycentric, fraction),
        }
    }
}

struct Face {
    key: SurfaceKey,
    point: Vec3,
    normal: Vec3,
    polygon: [DVec2; 4],
    minimum: Vec3,
    maximum: Vec3,
}
impl Face {
    fn contains(&self, point: Vec3) -> bool {
        let point = DVec2::new(f64::from(point.x), f64::from(point.z));
        (0..4).all(|edge| {
            cross(
                self.polygon[(edge + 1) % 4] - self.polygon[edge],
                point - self.polygon[edge],
            ) >= -CLIP_EPS
        })
    }

    fn surface_at(&self, point: Vec3) -> Vec3 {
        let normal = self.normal.as_dvec3();
        let origin = self.point.as_dvec3();
        let x = f64::from(point.x);
        let z = f64::from(point.z);
        let y = origin.y - (normal.x * (x - origin.x) + normal.z * (z - origin.z)) / normal.y;
        Vec3::new(point.x, y as f32, point.z)
    }
}

fn same_plane(plane: StancePlane, face: &Face) -> bool {
    face.key == plane.key
        && face.normal.dot(plane.normal) > 1.0 - 1e-5
        && (face.point - plane.point).dot(plane.normal).abs() < EPS
}

fn cross(a: DVec2, b: DVec2) -> f64 {
    a.x * b.y - a.y * b.x
}

/// Upward finite faces from each solid part, with their own local offsets.
fn faces(body: &SurfaceSnapshot) -> Vec<Face> {
    let rotation = Quat::from_array(body.pose.rotation).normalize();
    let position = Vec3::from_array(body.pose.position);
    let mut result = Vec::new();
    for part in body.shape.boxes() {
        append_box_faces(&mut result, body.key, part, position, rotation);
    }
    result
}

fn append_box_faces(
    result: &mut Vec<Face>,
    key: SurfaceKey,
    part: SurfaceBox,
    position: Vec3,
    rotation: Quat,
) {
    let half = Vec3::from_array(part.size) * 0.5;
    let center = position + rotation * Vec3::from_array(part.center);
    let transform = |local: Vec3| center + rotation * local;
    let mut minimum = Vec3::splat(f32::INFINITY);
    let mut maximum = Vec3::splat(f32::NEG_INFINITY);
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let corner = transform(Vec3::new(x, y, z) * half);
                minimum = minimum.min(corner);
                maximum = maximum.max(corner);
            }
        }
    }
    for axis in 0..3 {
        for sign in [-1.0, 1.0] {
            let mut normal = Vec3::ZERO;
            normal[axis] = sign;
            let world_normal = (rotation * normal).normalize();
            // Vertical/downward faces cannot define finite upward clearance.
            // A solid-origin/steep nearest query still blocks a floor behind them.
            if world_normal.y <= 1e-6 {
                continue;
            }
            let center = normal * half;
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(a, b)| {
                let mut local = center;
                local[u] += a * half[u];
                local[v] += b * half[v];
                transform(local)
            });
            let mut polygon = corners.map(|p| DVec2::new(f64::from(p.x), f64::from(p.z)));
            let area = (0..4)
                .map(|i| cross(polygon[i], polygon[(i + 1) % 4]))
                .sum::<f64>();
            if area.abs() <= CLIP_EPS {
                continue;
            }
            if area < 0.0 {
                polygon.reverse();
            }
            result.push(Face {
                key,
                point: corners[0],
                normal: world_normal,
                polygon,
                minimum,
                maximum,
            });
        }
    }
}

/// Sutherland-Hodgman intersection in XZ; all generated points remain on the
/// original skinned triangle, with independently checkable barycentric weights.
fn clip_triangle(triangle: [Vec3; 3], face: &Face) -> Vec<ClipPoint> {
    let mut output = triangle
        .into_iter()
        .zip([DVec3::X, DVec3::Y, DVec3::Z])
        .map(|(point, barycentric)| ClipPoint {
            point: point.as_dvec3(),
            barycentric,
        })
        .collect::<Vec<_>>();
    for edge in 0..4 {
        let a = face.polygon[edge];
        let delta = face.polygon[(edge + 1) % 4] - a;
        let input = std::mem::take(&mut output);
        if input.is_empty() {
            break;
        }
        let mut previous = input[input.len() - 1];
        let mut previous_distance = cross(delta, previous.xz() - a);
        for current in input {
            let distance = cross(delta, current.xz() - a);
            let inside = distance >= -CLIP_EPS;
            let previous_inside = previous_distance >= -CLIP_EPS;
            if inside != previous_inside {
                let denominator = previous_distance - distance;
                if denominator.abs() > f64::EPSILON {
                    output.push(
                        previous.lerp(current, (previous_distance / denominator).clamp(0.0, 1.0)),
                    );
                }
            }
            if inside {
                output.push(current);
            }
            previous = current;
            previous_distance = distance;
        }
    }
    output
}

fn landmark_stance(
    hits: &[SurfaceQuery; 4],
    foot: &SoleFoot,
    config: &TerrainConfig,
) -> Result<StancePlane, Unsupported> {
    let mut first = None;
    for (landmark, query) in foot.landmarks.iter().zip(hits) {
        let hit = match query {
            SurfaceQuery::Hit(hit) => *hit,
            SurfaceQuery::Miss => return Err(Unsupported::Missing),
            SurfaceQuery::Blocked(_) => return Err(Unsupported::Blocked),
        };
        if (hit.point.y - landmark.y).abs() > config.max_step_m + EPS {
            return Err(Unsupported::OutOfStepRange);
        }
        if let Some(plane) = first {
            let plane: StancePlane = plane;
            if hit.key != plane.key {
                return Err(Unsupported::MixedSupport);
            }
            if hit.normal.dot(plane.normal) < 1.0 - 1e-5
                || (hit.point - plane.point).dot(plane.normal).abs() > EPS
            {
                return Err(Unsupported::NonCoplanar);
            }
        } else {
            first = Some(StancePlane {
                key: hit.key,
                point: hit.point,
                normal: hit.normal,
            });
        }
    }
    first.ok_or(Unsupported::Missing)
}

pub(super) fn probe(
    scene: &SurfaceScene,
    foot: &SoleFoot,
    config: &TerrainConfig,
) -> Result<FootProbe, ProbeError> {
    config.validate().map_err(ProbeError::InvalidConfig)?;
    if scene.stamp().is_none() {
        return Err(ProbeError::Unavailable);
    }
    if foot.vertices.is_empty()
        || foot.vertices.len() > 6144
        || foot.triangles.is_empty()
        || foot.triangles.len() > 2048
        || foot
            .vertices
            .iter()
            .any(|v| !v.position.is_finite() || v.position.abs().max_element() > 1024.0)
        || foot
            .landmarks
            .iter()
            .any(|v| !v.is_finite() || v.abs().max_element() > 1024.0)
        || foot
            .triangles
            .iter()
            .any(|t| t.vertices.iter().any(|i| *i >= foot.vertices.len()))
    {
        return Err(ProbeError::InvalidSole);
    }
    let offset = config.max_step_m + config.probe_margin_m;
    let length = config.max_step_m * 2.0 + config.probe_margin_m;
    let slope = config.max_slope_degrees.to_radians().cos();
    let mut raw_hits = [SurfaceQuery::Miss; 4];
    for (index, landmark) in foot.landmarks.iter().enumerate() {
        raw_hits[index] = scene.query(*landmark + Vec3::Y * offset, Vec3::NEG_Y, length, slope)?;
    }
    let (mut stance, mut unsupported) = match landmark_stance(&raw_hits, foot, config) {
        Ok(plane) => (Some(plane), None),
        Err(reason) => (None, Some(reason)),
    };
    let all_faces: Vec<_> = scene.surfaces().flat_map(faces).collect();
    if let Some(plane) = stance
        && !all_faces.iter().any(|face| {
            same_plane(plane, face)
                && foot
                    .vertices
                    .iter()
                    .all(|point| face.contains(point.position))
        })
    {
        stance = None;
        unsupported = Some(Unsupported::IncompleteCoverage);
    }
    let mut minimum: Option<ClearanceSample> = None;
    let mut maximum_lift: Option<ClearanceSample> = None;
    let mut interior_occluded = false;
    let mut interior_blocked = false;
    let mut interior_steep = false;
    for (triangle_index, source_triangle) in foot.triangles.iter().enumerate() {
        let triangle = source_triangle.vertices.map(|i| foot.vertices[i].position);
        let tri_min = triangle
            .into_iter()
            .fold(Vec3::splat(f32::INFINITY), Vec3::min);
        let tri_max = triangle
            .into_iter()
            .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
        for face in &all_faces {
            if tri_max.x < face.minimum.x
                || tri_min.x > face.maximum.x
                || tri_max.z < face.minimum.z
                || tri_min.z > face.maximum.z
                || tri_max.y + offset < face.minimum.y
                || tri_min.y - offset > face.maximum.y
            {
                continue;
            }
            let mut polygon = clip_triangle(triangle, face);
            if polygon.is_empty() {
                continue;
            }
            // The extrema of signed distance occur at the clipped vertices. A
            // centroid also checks visibility when all extrema lie exactly on edges.
            let count = polygon.len() as f64;
            let center = ClipPoint {
                point: polygon.iter().map(|p| p.point).sum::<DVec3>() / count,
                barycentric: polygon.iter().map(|p| p.barycentric).sum::<DVec3>() / count,
            };
            polygon.push(center);
            for sample in polygon {
                let foot_point = sample.point.as_vec3();
                let origin = foot_point + Vec3::Y * offset;
                let nearest = scene.query(origin, Vec3::NEG_Y, length, 0.0)?;
                let hit = match nearest {
                    SurfaceQuery::Hit(hit) => hit,
                    SurfaceQuery::Miss => continue,
                    SurfaceQuery::Blocked(_) => {
                        interior_blocked = true;
                        continue;
                    }
                };
                // A candidate face hidden by a closer physical object is never
                // accepted. Its occluder is tested through its own exact polygon.
                if hit.key != face.key {
                    continue;
                }
                let surface_point = face.surface_at(foot_point);
                if hit.point.distance(surface_point) > EPS * 3.0 {
                    continue;
                }
                // At an exact shared edge Avian may return the adjacent face's
                // normal or -ray.direction. Identity and the actual nearest
                // point establish visibility; this finite face retains its own
                // geometric normal for distance and slope classification.
                interior_occluded |= stance.is_some_and(|plane| !same_plane(plane, face));
                interior_steep |= face.normal.y + 1e-6 < slope;
                let signed_distance =
                    (sample.point - surface_point.as_dvec3()).dot(face.normal.as_dvec3()) as f32;
                let vertical_correction = (config.clearance_m - signed_distance) / face.normal.y;
                if !signed_distance.is_finite() || !vertical_correction.is_finite() {
                    return Err(ProbeError::InvalidSole);
                }
                let sample = ClearanceSample {
                    key: face.key,
                    triangle: triangle_index,
                    barycentric: sample.barycentric.as_vec3().to_array(),
                    foot_point,
                    surface_point,
                    normal: face.normal,
                    signed_distance,
                    vertical_correction,
                };
                if minimum
                    .as_ref()
                    .is_none_or(|old| signed_distance < old.signed_distance)
                {
                    minimum = Some(sample);
                }
                if vertical_correction > 0.0
                    && maximum_lift
                        .as_ref()
                        .is_none_or(|old| vertical_correction > old.vertical_correction)
                {
                    maximum_lift = Some(sample);
                }
            }
        }
    }
    if interior_blocked || interior_steep {
        stance = None;
        unsupported = Some(Unsupported::Blocked);
    } else if interior_occluded {
        stance = None;
        unsupported = Some(Unsupported::Occluded);
    }
    if maximum_lift.is_some_and(|sample| {
        sample.vertical_correction > config.max_step_m + config.clearance_m + EPS
    }) {
        stance = None;
        unsupported = Some(Unsupported::OutOfStepRange);
    }
    Ok(FootProbe {
        raw_hits,
        stance,
        minimum,
        maximum_lift,
        unsupported,
    })
}
