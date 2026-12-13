//! Assemble OSM relation outlines and associate holes while keeping exact source rings.

use crate::{
    cutout::polygon_touches_area,
    node_index::{NodeError, NodeIndex},
    projection::{HorizontalPoint, OrenburgProjection},
    rings::{MemberWay, RingError, assemble},
};

/// One outer boundary and its associated holes.
#[derive(Clone, Debug, PartialEq)]
pub struct Polygon {
    /// Closed original outer ring.
    pub outer: Vec<HorizontalPoint>,
    /// Closed original inner rings.
    pub holes: Vec<Vec<HorizontalPoint>>,
}

impl Polygon {
    /// Whether a point lies in the outer ring outside the interior rings.
    pub fn contains(&self, position: HorizontalPoint) -> bool {
        contains(&self.outer, position) && !self.holes.iter().any(|hole| contains(hole, position))
    }
}

/// Geometry errors that must appear in the map extraction report.
#[derive(Debug, PartialEq, Eq)]
pub enum AreaError {
    /// Invalid or incomplete OSM ring.
    Ring(RingError),
    /// A referenced source node could not be used.
    Node(NodeError),
    /// One of the original inner rings has no containing outer ring.
    UnassignedHole,
}

/// Resolve all the source rings and return the polygons that touch the 25 km cutout.
pub fn crop_area(
    outer: &[MemberWay<'_>],
    inner: &[MemberWay<'_>],
    nodes: &NodeIndex,
    projection: &OrenburgProjection,
) -> Result<Vec<Polygon>, AreaError> {
    let project = |refs: &[i64]| nodes.project_way(projection, refs).map_err(AreaError::Node);
    let outer = assemble(outer).map_err(AreaError::Ring)?;
    let mut polygons = outer
        .iter()
        .map(|ring| {
            let outer = project(ring)?;
            Ok((
                unsigned_area(&outer),
                Polygon {
                    outer,
                    holes: Vec::new(),
                },
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for ring in assemble(inner).map_err(AreaError::Ring)? {
        let hole = project(&ring)?;
        let index = polygons
            .iter()
            .enumerate()
            .filter(|(_, (_, polygon))| contains(&polygon.outer, hole[0]))
            .min_by(|(_, (first, _)), (_, (second, _))| first.total_cmp(second))
            .map(|(index, _)| index)
            .ok_or(AreaError::UnassignedHole)?;
        polygons[index].1.holes.push(hole);
    }
    Ok(polygons
        .into_iter()
        .map(|(_, polygon)| polygon)
        .filter(|polygon| {
            let holes: Vec<_> = polygon.holes.iter().map(Vec::as_slice).collect();
            polygon_touches_area(&polygon.outer, &holes)
        })
        .collect())
}

fn unsigned_area(ring: &[HorizontalPoint]) -> f64 {
    let origin = ring[0];
    ring.windows(2)
        .map(|edge| {
            let a = (edge[0].x_m - origin.x_m, edge[0].z_m - origin.z_m);
            let b = (edge[1].x_m - origin.x_m, edge[1].z_m - origin.z_m);
            a.0 * b.1 - a.1 * b.0
        })
        .sum::<f64>()
        .abs()
        * 0.5
}

fn contains(ring: &[HorizontalPoint], point: HorizontalPoint) -> bool {
    let mut inside = false;
    for pair in ring.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        if (a.z_m > point.z_m) != (b.z_m > point.z_m)
            && a.x_m + (point.z_m - a.z_m) * (b.x_m - a.x_m) / (b.z_m - a.z_m) > point.x_m
        {
            inside = !inside;
        }
    }
    inside
}
