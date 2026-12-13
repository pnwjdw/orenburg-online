//! Select complete OSM geometry that touches the 25 km extraction area.
use crate::projection::HorizontalPoint;

const EXTRACT_RADIUS_SQUARED_M: f64 = 25_000.0 * 25_000.0;

/// The inclusive section of an edge inside the local extraction circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InsideSegment {
    /// First included fraction of the source edge, from zero to one.
    pub start: f64,
    /// Last included fraction of the source edge, from zero to one.
    pub end: f64,
}

/// Intersect a source edge with the closed 25 km extraction circle.
pub fn inside_segment(start: HorizontalPoint, end: HorizontalPoint) -> Option<InsideSegment> {
    if ![start.x_m, start.z_m, end.x_m, end.z_m]
        .into_iter()
        .all(f64::is_finite)
    {
        return None;
    }
    let dx = end.x_m - start.x_m;
    let dz = end.z_m - start.z_m;
    let length_squared = dx * dx + dz * dz;
    if !length_squared.is_finite() {
        return None;
    }
    if length_squared == 0.0 {
        return in_radius(start).then_some(InsideSegment {
            start: 0.0,
            end: 1.0,
        });
    }
    let closest = -(start.x_m * dx + start.z_m * dz) / length_squared;
    let x = start.x_m + closest * dx;
    let z = start.z_m + closest * dz;
    let remaining = EXTRACT_RADIUS_SQUARED_M - (x * x + z * z);
    if remaining < 0.0 {
        return None;
    }
    let half_span = (remaining / length_squared).sqrt();
    let visible = InsideSegment {
        start: (closest - half_span).max(0.0),
        end: (closest + half_span).min(1.0),
    };
    (visible.start <= visible.end).then_some(visible)
}

/// A selected way is retained with all of its resolved source vertices.
pub fn way_touches_area(nodes: &[HorizontalPoint]) -> bool {
    nodes.first().is_some_and(|point| in_radius(*point))
        || nodes
            .windows(2)
            .any(|edge| inside_segment(edge[0], edge[1]).is_some())
}

/// Include a polygon containing the cutout even when all its edges are outside.
pub fn polygon_touches_area(outer: &[HorizontalPoint], holes: &[&[HorizontalPoint]]) -> bool {
    if outer.len() < 3 {
        return false;
    }
    ring_intersects_circle(outer)
        || holes.iter().any(|ring| ring_intersects_circle(ring))
        || (ring_contains_origin(outer) && !holes.iter().any(|ring| ring_contains_origin(ring)))
}

fn in_radius(point: HorizontalPoint) -> bool {
    point.x_m * point.x_m + point.z_m * point.z_m <= EXTRACT_RADIUS_SQUARED_M
}

fn edges(
    ring: &[HorizontalPoint],
) -> impl Iterator<Item = (HorizontalPoint, HorizontalPoint)> + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

fn ring_intersects_circle(ring: &[HorizontalPoint]) -> bool {
    edges(ring).any(|(start, end)| inside_segment(start, end).is_some())
}

fn ring_contains_origin(ring: &[HorizontalPoint]) -> bool {
    let mut contains = false;
    for (a, b) in edges(ring) {
        if (a.z_m > 0.0) != (b.z_m > 0.0) && a.x_m - a.z_m * (b.x_m - a.x_m) / (b.z_m - a.z_m) > 0.0
        {
            contains = !contains;
        }
    }
    contains
}
