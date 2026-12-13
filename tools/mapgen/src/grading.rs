//! Terrain foundations follow road profiles and preserved building footprints.

use crate::{areas::Polygon, projection::HorizontalPoint};
use rstar::{AABB, RTree, RTreeObject};

type Point = [f64; 2];

const FEATHER_M: f64 = 16.0;

#[derive(Default)]
pub(crate) struct Grades(Vec<Grade>);

pub(crate) struct Ground(RTree<Grade>);

struct Grade {
    bounds: AABB<Point>,
    order: usize,
    shape: Shape,
}

enum Shape {
    Segment {
        start: HorizontalPoint,
        end: HorizontalPoint,
        height: [f64; 2],
        half_width: f64,
    },
    Foundation {
        polygon: Polygon,
        height: f64,
    },
}

impl Grades {
    pub(crate) fn road(
        &mut self,
        start: HorizontalPoint,
        end: HorizontalPoint,
        height: [f64; 2],
        half_width: f64,
    ) {
        if start != end && half_width > 0.0 {
            let bounds = AABB::from_corners(xz(start), xz(end));
            self.add(
                bounds,
                half_width + FEATHER_M,
                Shape::Segment {
                    start,
                    end,
                    height,
                    half_width,
                },
            );
        }
    }

    pub(crate) fn foundation(&mut self, polygon: &Polygon, height: f64) {
        let points = polygon.outer.iter().copied().map(xz).collect::<Vec<_>>();
        let bounds = AABB::from_points(&points);
        self.add(
            bounds,
            FEATHER_M,
            Shape::Foundation {
                polygon: polygon.clone(),
                height,
            },
        );
    }

    fn add(&mut self, bounds: AABB<Point>, padding: f64, shape: Shape) {
        let low = bounds.lower().map(|axis| axis - padding);
        let high = bounds.upper().map(|axis| axis + padding);
        self.0.push(Grade {
            bounds: AABB::from_corners(low, high),
            order: self.0.len(),
            shape,
        });
    }

    pub(crate) fn ground(self) -> Ground {
        Ground(RTree::bulk_load(self.0))
    }
}

impl Ground {
    pub(crate) fn height(&self, point: HorizontalPoint, base: f64, shore_m: f64) -> f64 {
        if shore_m <= 0.0 {
            return base;
        }
        let envelope = AABB::from_point(xz(point));
        let mut grades = self
            .0
            .locate_in_envelope_intersecting(envelope)
            .collect::<Vec<_>>();
        // Index traversal order is not part of the serialized map's rounding.
        grades.sort_unstable_by_key(|grade| grade.order);
        let mut average = 0.0;
        let mut total = 0.0;
        let mut weight: f64 = 0.0;
        for grade in grades {
            let (height, distance) = match &grade.shape {
                Shape::Segment {
                    start,
                    end,
                    height,
                    half_width,
                } => {
                    let (distance, fraction) = segment_distance(point, *start, *end);
                    let height = (height[1] - height[0]).mul_add(fraction, height[0]);
                    (height, distance - half_width)
                }
                Shape::Foundation { polygon, height } => {
                    (*height, foundation_distance(polygon, point))
                }
            };
            let force = smooth(1.0 - distance.max(0.0) / FEATHER_M);
            weight = weight.max(force);
            total += force;
            average = height.mul_add(force, average);
        }
        if total == 0.0 {
            return base;
        }
        let weight = weight * smooth(shore_m / 20.0);
        (average / total - base).mul_add(weight, base).max(0.0)
    }
}

impl RTreeObject for Grade {
    type Envelope = AABB<Point>;

    fn envelope(&self) -> Self::Envelope {
        self.bounds
    }
}

fn foundation_distance(polygon: &Polygon, point: HorizontalPoint) -> f64 {
    let mut distance = f64::INFINITY;
    let mut inside = false;
    for ring in std::iter::once(&polygon.outer).chain(&polygon.holes) {
        for edge in ring.windows(2) {
            let a = edge[0];
            let b = edge[1];
            let (edge_distance, _) = segment_distance(point, a, b);
            distance = distance.min(edge_distance);
            if (a.z_m > point.z_m) != (b.z_m > point.z_m) {
                inside ^=
                    a.x_m + (point.z_m - a.z_m) * (b.x_m - a.x_m) / (b.z_m - a.z_m) > point.x_m;
            }
        }
    }
    if inside { -distance } else { distance }
}

fn segment_distance(point: HorizontalPoint, a: HorizontalPoint, b: HorizontalPoint) -> (f64, f64) {
    let dx = b.x_m - a.x_m;
    let dz = b.z_m - a.z_m;
    let length_squared = dx * dx + dz * dz;
    let fraction = if length_squared > 0.0 {
        ((dx * (point.x_m - a.x_m) + dz * (point.z_m - a.z_m)) / length_squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let distance =
        (dx.mul_add(fraction, a.x_m) - point.x_m).hypot(dz.mul_add(fraction, a.z_m) - point.z_m);
    (distance, fraction)
}

fn smooth(fraction: f64) -> f64 {
    let fraction = fraction.clamp(0.0, 1.0);
    fraction * fraction * (3.0 - 2.0 * fraction)
}

fn xz(point: HorizontalPoint) -> Point {
    [point.x_m, point.z_m]
}
