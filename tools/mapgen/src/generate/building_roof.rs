//! Gabled roofs on source footprints with an unambiguous rectangular span.

use super::value;
use crate::{
    areas::Polygon,
    chunks::PointMm,
    meshes::{self, Triangles},
    projection::HorizontalPoint,
    tags::{BuildingHeight, Tags},
    tile_mesh::WorldVertex,
};

/// The original walls up to the eave, enclosed gable ends and upward roof faces.
pub(super) fn envelope(
    footprint: &Polygon,
    tags: Tags<'_>,
    height: BuildingHeight,
    foundation: f64,
    embed: f64,
) -> Option<(Triangles, Triangles)> {
    let low_house = matches!(value(tags, "building"), Some("house" | "detached"));
    match value(tags, "roof:shape") {
        Some("gabled") => {}
        None if low_house => {}
        _ => return None,
    }
    let across = match value(tags, "roof:orientation") {
        Some("across") => true,
        None | Some("along") => false,
        _ => return None,
    };
    if value(tags, "roof:direction").is_some() {
        return None;
    }
    let [a, b, c, d] = span(footprint, across)?;
    let width_m = length(a, d) * 0.001;
    let roof = match value(tags, "roof:height") {
        Some(tag) => crate::tags::metres(tag)?,
        None if low_house => 1.2_f64.min(width_m * 0.38),
        None => (width_m * 0.29).clamp(0.65, 3.2),
    };
    let eave = height.top - roof;
    if roof < 0.35 || eave - height.bottom < 2.0 {
        return None;
    }
    let top_y = meshes::elevation(foundation + height.top)?;
    let eave_height = BuildingHeight {
        top: eave + embed,
        ..height
    };
    let mut walls = meshes::walls(footprint, eave_height, foundation - embed)?;
    let base_y = walls.first()?[1][1];
    if base_y >= top_y {
        return None;
    }
    let [aa, bb, cc, dd] = [a, b, c, d].map(|point| vertex(point, base_y));
    let ra = vertex(midpoint(a, d), top_y);
    let rb = vertex(midpoint(b, c), top_y);
    // The original wall extractor uses interior-on-left order in X/Z.
    // These faces share the exact eave endpoints and face outward at both ends.
    walls.extend([[aa, dd, ra], [bb, rb, cc]]);
    let roof = vec![[aa, ra, bb], [bb, ra, rb], [ra, dd, rb], [rb, dd, cc]];
    roof.iter()
        .all(|&face| upward(face))
        .then_some((walls, roof))
}

fn span(footprint: &Polygon, across: bool) -> Option<[PointMm; 4]> {
    let [a, b, c, d, end] = footprint.outer.as_slice() else {
        return None;
    };
    if a != end || !footprint.holes.is_empty() {
        return None;
    }
    let quantize = |point: &HorizontalPoint| PointMm::from_projection(*point);
    let mut ring = [quantize(a)?, quantize(b)?, quantize(c)?, quantize(d)?];
    let sides = std::array::from_fn::<_, 4, _>(|i| vector(ring[i], ring[(i + 1) % 4]));
    let lengths = sides.map(|[x, z]| x.hypot(z));
    if lengths.iter().any(|&span| span < 1_800.0) {
        return None;
    }
    for i in 0..4 {
        let j = (i + 1) % 4;
        let [ax, az] = sides[i];
        let [bx, bz] = sides[j];
        let cosine = (ax * bx + az * bz) / (lengths[i] * lengths[j]);
        if cosine.abs() > 0.07 {
            return None;
        }
    }
    let ninety = sides[0][0] * sides[1][1] - sides[0][1] * sides[1][0];
    let consistent_winding = (1..4).all(|i| {
        let j = (i + 1) % 4;
        (sides[i][0] * sides[j][1] - sides[i][1] * sides[j][0]).signum() == ninety.signum()
    });
    if !consistent_winding {
        return None;
    }
    if ninety < 0.0 {
        ring.swap(1, 3);
    }
    if (length(ring[0], ring[1]) < length(ring[1], ring[2])) != across {
        ring.rotate_left(1);
    }
    Some(ring)
}

fn vector(from: PointMm, to: PointMm) -> [f64; 2] {
    [
        f64::from(to.x) - f64::from(from.x),
        f64::from(to.z) - f64::from(from.z),
    ]
}

fn length(a: PointMm, b: PointMm) -> f64 {
    let [x, z] = vector(a, b);
    x.hypot(z)
}

fn midpoint(a: PointMm, b: PointMm) -> PointMm {
    let mid = |a: i32, b: i32| ((f64::from(a) + f64::from(b)) * 0.5).round() as i32;
    PointMm {
        x: mid(a.x, b.x),
        z: mid(a.z, b.z),
    }
}

fn vertex(flat: PointMm, y: i32) -> WorldVertex {
    [flat.x, y, flat.z]
}

fn upward([a, b, c]: [WorldVertex; 3]) -> bool {
    let delta = |from, to| i128::from(to) - i128::from(from);
    delta(a[2], b[2]) * delta(a[0], c[0]) > delta(a[0], b[0]) * delta(a[2], c[2])
}
