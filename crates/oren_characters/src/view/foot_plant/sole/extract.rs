//! Bind-space lower-envelope extraction; no animation or world-state mutation.

use super::*;
use bevy::math::{DVec2, DVec3};

const NORMAL_EPSILON: f64 = 0.0001;
const POSITION_EPSILON: f64 = 0.000001;
const AREA_EPSILON: f64 = 0.00000001;

struct Triangle {
    mesh: usize,
    index: usize,
    vertices: [usize; 3],
    points: [DVec3; 3],
    normal: DVec3,
    side: usize,
}

fn key(point: DVec3) -> [i64; 3] {
    point
        .to_array()
        .map(|v| (v / POSITION_EPSILON).round() as i64)
}

fn triangles(meshes: &[MeshData]) -> Result<Vec<Triangle>> {
    let mut result = Vec::new();
    for (mesh, data) in meshes.iter().enumerate() {
        for (index, vertices) in data.triangles.iter().copied().enumerate() {
            let Some(side) = data.vertices[vertices[0]].side else {
                continue;
            };
            if vertices
                .iter()
                .any(|i| data.vertices[*i].side != Some(side))
            {
                continue;
            }
            let points = vertices.map(|i| data.vertices[i].position.as_dvec3());
            let cross = (points[1] - points[0]).cross(points[2] - points[0]);
            if !cross.is_finite() || cross.length_squared() < 1e-20 {
                return Err(SoleError::Unsupported("degenerate leg triangle"));
            }
            result.push(Triangle {
                mesh,
                index,
                vertices,
                points,
                normal: cross.normalize(),
                side,
            });
        }
    }
    Ok(result)
}

fn component(triangles: &[Triangle], side: usize) -> Result<Vec<usize>> {
    let mut adjacent: BTreeMap<[i64; 3], Vec<usize>> = BTreeMap::new();
    let mut downward = Vec::new();
    for (index, triangle) in triangles.iter().enumerate() {
        if triangle.side == side && triangle.normal.y < -NORMAL_EPSILON {
            downward.push(index);
            for point in triangle.points {
                adjacent.entry(key(point)).or_default().push(index);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    for first in downward {
        if seen.contains(&first) {
            continue;
        }
        let mut pending = vec![first];
        let mut group = Vec::new();
        let mut bottom = f64::INFINITY;
        while let Some(index) = pending.pop() {
            if !seen.insert(index) {
                continue;
            }
            group.push(index);
            for point in triangles[index].points {
                bottom = bottom.min(point.y);
                pending.extend(
                    adjacent
                        .get(&key(point))
                        .ok_or(SoleError::Unsupported("lost patch adjacency"))?,
                );
            }
        }
        groups.push((bottom, group));
    }
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    let Some((bottom, _)) = groups.first() else {
        return Err(SoleError::Unsupported("missing lower patch"));
    };
    if groups
        .get(1)
        .is_some_and(|(next, _)| (*next - bottom).abs() < POSITION_EPSILON)
    {
        return Err(SoleError::Unsupported(
            "ambiguous disconnected lowest patches",
        ));
    }
    let (_, mut chosen) = groups.remove(0);
    chosen.sort_unstable();
    if chosen.len() < 2 || chosen.len() > MAX_PATCH_TRIANGLES {
        return Err(SoleError::Unsupported("sole triangle budget"));
    }
    Ok(chosen)
}

fn clip(poly: Vec<DVec2>, a: f64, b: f64, c: f64) -> Vec<DVec2> {
    let mut output = Vec::new();
    for (index, point) in poly.iter().copied().enumerate() {
        let next = poly[(index + 1) % poly.len()];
        let p = a * point.x + b * point.y + c;
        let q = a * next.x + b * next.y + c;
        if p >= -1e-12 {
            output.push(point);
        }
        if (p >= -1e-12) != (q >= -1e-12) {
            output.push(point.lerp(next, p / (p - q)));
        }
    }
    output
}

fn area(poly: &[DVec2]) -> f64 {
    poly.iter()
        .enumerate()
        .map(|(i, p)| p.perp_dot(poly[(i + 1) % poly.len()]))
        .sum::<f64>()
        .abs()
        * 0.5
}

fn overlap(a: &Triangle, b: &Triangle) -> Vec<DVec2> {
    let project = |p: DVec3| DVec2::new(p.x, p.z);
    let mut poly: Vec<_> = a.points.into_iter().map(project).collect();
    let points = b.points.map(project);
    let sign = (points[1] - points[0])
        .perp_dot(points[2] - points[0])
        .signum();
    for i in 0..3 {
        let p = points[i];
        let q = points[(i + 1) % 3];
        poly = clip(
            poly,
            sign * (p.y - q.y),
            sign * (q.x - p.x),
            sign * (q.y * p.x - q.x * p.y),
        );
    }
    poly
}

fn height(t: &Triangle, p: DVec2) -> f64 {
    let o = t.points[0];
    o.y - (t.normal.x * (p.x - o.x) + t.normal.z * (p.y - o.z)) / t.normal.y
}

fn hull(mut points: Vec<DVec2>) -> Vec<DVec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut lower = Vec::new();
    let mut upper = Vec::new();
    let turn = |a: DVec2, b: DVec2, c: DVec2| (b - a).perp_dot(c - a);
    for point in points.iter().copied() {
        while lower.len() >= 2 && turn(lower[lower.len() - 2], lower[lower.len() - 1], point) <= 0.0
        {
            lower.pop();
        }
        lower.push(point);
    }
    for point in points.into_iter().rev() {
        while upper.len() >= 2 && turn(upper[upper.len() - 2], upper[upper.len() - 1], point) <= 0.0
        {
            upper.pop();
        }
        upper.push(point);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Projected (x, z) bounds and the height range of a triangle.
fn extent(t: &Triangle) -> ([f64; 4], f64, f64) {
    let xs = t.points.map(|p| p.x);
    let zs = t.points.map(|p| p.z);
    let ys = t.points.map(|p| p.y);
    (
        [
            xs.into_iter().fold(f64::INFINITY, f64::min),
            xs.into_iter().fold(f64::NEG_INFINITY, f64::max),
            zs.into_iter().fold(f64::INFINITY, f64::min),
            zs.into_iter().fold(f64::NEG_INFINITY, f64::max),
        ],
        ys.into_iter().fold(f64::INFINITY, f64::min),
        ys.into_iter().fold(f64::NEG_INFINITY, f64::max),
    )
}

fn apart(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[1] < b[0] || b[1] < a[0] || a[3] < b[2] || b[3] < a[2]
}

fn validate(meshes: &[MeshData], all: &[Triangle], chosen: &[usize], side: usize) -> Result<()> {
    let mut projected = 0.0;
    let mut points = Vec::new();
    // Everything that could lie under the patch. A triangle wholly above a
    // patch triangle, or beside it, cannot occlude it: without this cull the
    // full check of a real outsole against the whole worn leg froze the game
    // for 188 ms on every model change.
    let others: Vec<(&Triangle, [f64; 4], f64)> = all
        .iter()
        .filter(|t| t.side == side && t.normal.y.abs() >= NORMAL_EPSILON)
        .map(|t| {
            let (bounds, low, _) = extent(t);
            (t, bounds, low)
        })
        .collect();
    let extents: Vec<_> = chosen.iter().map(|i| extent(&all[*i])).collect();
    for (slot, index) in chosen.iter().enumerate() {
        let t = &all[*index];
        if t.vertices
            .iter()
            .any(|v| meshes[t.mesh].vertices[*v].normal.as_dvec3().dot(t.normal) <= 0.0)
        {
            return Err(SoleError::Unsupported("inward lower-face winding"));
        }
        let projected_points = t.points.map(|p| DVec2::new(p.x, p.z));
        projected += area(&projected_points);
        points.extend(projected_points);
        let (bounds, _, high) = extents[slot];
        for (other, other_bounds, other_low) in &others {
            if *other_low >= high + POSITION_EPSILON || apart(&bounds, other_bounds) {
                continue;
            }
            let intersection = overlap(t, other);
            if intersection.len() >= 3
                && area(&intersection) > 1e-13
                && intersection
                    .iter()
                    .any(|p| height(other, *p) - height(t, *p) < -POSITION_EPSILON)
            {
                return Err(SoleError::Unsupported("lower patch is occluded"));
            }
        }
    }
    let hull_area = area(&hull(points));
    let mut overlap_area = 0.0;
    for (i, index) in chosen.iter().enumerate() {
        for (j, other) in chosen.iter().enumerate().skip(i + 1) {
            if apart(&extents[i].0, &extents[j].0) {
                continue;
            }
            overlap_area += area(&overlap(&all[*index], &all[*other]));
        }
    }
    if hull_area < 0.0001
        || (hull_area - projected).abs() > AREA_EPSILON
        || overlap_area > AREA_EPSILON
    {
        // Concave/disconnected or folded candidates need explicit reviewed
        // metadata; do not turn an unknown gap into an imaginary sole polygon.
        return Err(SoleError::Unsupported(
            "incomplete/overlapping projected sole",
        ));
    }
    Ok(())
}

fn landmarks(
    meshes: &[MeshData],
    names: &[String],
    vertices: &[VertexRef],
    side: usize,
) -> Result<[usize; 4]> {
    let suffix = if side == 0 { "l" } else { "r" };
    let joint = |prefix: &str| -> Result<usize> {
        names
            .iter()
            .position(|n| n == &format!("{prefix}_{suffix}"))
            .ok_or(SoleError::Unsupported("foot/ball bind landmark"))
    };
    let binds = &meshes[0].inverse_binds;
    let foot = Vec3::from(binds[joint("foot")?].inverse().translation);
    let ball = Vec3::from(binds[joint("ball")?].inverse().translation);
    let leaf = Vec3::from(binds[joint("ball_leaf")?].inverse().translation);
    let forward = Vec3::new(leaf.x - foot.x, 0.0, leaf.z - foot.z)
        .try_normalize()
        .ok_or(SoleError::Unsupported("bind foot direction"))?;
    if (ball - foot).dot(forward) <= 0.0 {
        return Err(SoleError::Unsupported("reversed bind foot chain"));
    }
    let across = Vec3::Y.cross(forward);
    let point = |i: usize| meshes[vertices[i].mesh].vertices[vertices[i].vertex].position;
    let bottom = vertices
        .iter()
        .map(|v| meshes[v.mesh].vertices[v.vertex].position.y)
        .fold(f32::INFINITY, f32::min);
    let flat: Vec<_> = (0..vertices.len())
        .filter(|i| (point(*i).y - bottom).abs() <= 0.00001)
        .collect();
    if flat.len() < 3 {
        return Err(SoleError::Unsupported("no stable bottom landmarks"));
    }
    let fore: Vec<_> = flat
        .iter()
        .copied()
        .filter(|i| (point(*i) - ball).dot(forward) >= 0.0)
        .collect();
    if fore.len() < 2 {
        return Err(SoleError::Unsupported("no forefoot patch"));
    }
    let toe = *flat
        .iter()
        .max_by(|a, b| point(**a).dot(forward).total_cmp(&point(**b).dot(forward)))
        .ok_or(SoleError::Unsupported("toe"))?;
    let rear = flat
        .iter()
        .map(|i| point(*i).dot(forward))
        .fold(f32::INFINITY, f32::min);
    let heel = *flat
        .iter()
        .filter(|i| point(**i).dot(forward) <= rear + 0.000001)
        .min_by(|a, b| {
            (point(**a) - foot)
                .dot(across)
                .abs()
                .total_cmp(&(point(**b) - foot).dot(across).abs())
        })
        .ok_or(SoleError::Unsupported("heel"))?;
    let left = *fore
        .iter()
        .min_by(|a, b| point(**a).dot(across).total_cmp(&point(**b).dot(across)))
        .ok_or(SoleError::Unsupported("forefoot edge"))?;
    let right = *fore
        .iter()
        .max_by(|a, b| point(**a).dot(across).total_cmp(&point(**b).dot(across)))
        .ok_or(SoleError::Unsupported("forefoot edge"))?;
    if (point(left) - point(heel))
        .cross(point(right) - point(heel))
        .length()
        < 0.0002
    {
        return Err(SoleError::Unsupported("collinear sole landmarks"));
    }
    Ok([heel, left, right, toe])
}

pub(super) fn patches(meshes: &[MeshData], names: &[String]) -> Result<[Patch; 2]> {
    let all = triangles(meshes)?;
    let build = |side| -> Result<Patch> {
        let chosen = component(&all, side)?;
        validate(meshes, &all, &chosen, side)?;
        let mut vertices = Vec::new();
        let mut indices = BTreeMap::new();
        let mut triangles = Vec::new();
        for selected in chosen {
            let triangle = &all[selected];
            let local = triangle.vertices.map(|vertex| {
                let reference = VertexRef {
                    mesh: triangle.mesh,
                    vertex,
                };
                *indices.entry(reference).or_insert_with(|| {
                    let index = vertices.len();
                    vertices.push(reference);
                    index
                })
            });
            triangles.push((triangle.mesh, triangle.index, local));
        }
        let landmarks = landmarks(meshes, names, &vertices, side)?;
        Ok(Patch {
            vertices,
            triangles,
            landmarks,
        })
    };
    Ok([build(0)?, build(1)?])
}
