//! Exact-ring water classification and distance to the exposed shoreline.

use crate::{areas::Polygon, projection::HorizontalPoint, terrain::fallback_height};
use rstar::{
    AABB, Envelope, RTree, RTreeObject,
    primitives::{GeomWithData, Line, Rectangle},
};

type Point = [f64; 2];
type Segment = Line<Point>;
type IndexedBounds = GeomWithData<Rectangle<Point>, usize>;

/// A source ring or shoreline arrangement cannot describe a usable coast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShoreError {
    /// A non-finite point cannot belong to a shoreline.
    InvalidCoordinate,
    /// A ring ends at a different point from its start.
    UnclosedRing,
    /// A ring encloses no usable area.
    DegenerateRing,
    /// There is no stable dry side for a fragment.
    AmbiguousIntersection,
    /// The water arrangement covers the entire island boundary.
    NoExposedShore,
}

impl std::fmt::Display for ShoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCoordinate => write!(formatter, "неверная координата берега"),
            Self::UnclosedRing => write!(formatter, "незамкнутое кольцо берега"),
            Self::DegenerateRing => write!(formatter, "вырожденное кольцо берега"),
            Self::AmbiguousIntersection => write!(formatter, "неразрешимое пересечение берегов"),
            Self::NoExposedShore => write!(formatter, "у острова отсутствует открытый берег"),
        }
    }
}

impl std::error::Error for ShoreError {}

/// Exposed shoreline of the island and its water bodies, in local metres.
pub struct Shoreline {
    region: Region,
    edges: RTree<GeomWithData<Segment, bool>>,
}

impl Shoreline {
    /// Dry land is the island polygon with the union of inland water removed.
    pub fn new(island: &Polygon, inland_water: &[Polygon]) -> Result<Self, ShoreError> {
        let (region, source) = Region::new(island, inland_water)?;
        let mut exposed = Vec::new();
        for edge in &source {
            let mut cuts = vec![0.0, 1.0];
            for other in source.locate_in_envelope_intersecting(edge.envelope()) {
                add_intersections(edge, other, &mut cuts);
            }
            cuts.sort_unstable_by(f64::total_cmp);
            cuts.dedup_by(|a, b| (*a - *b).abs() <= PARAMETER_SLOP);
            for pair in cuts.windows(2) {
                let fragment = Segment::new(point_at(edge, pair[0]), point_at(edge, pair[1]));
                if fragment.length_2() == 0.0 {
                    continue;
                }
                if let Some(land_left) = exposed_side(edge, &fragment, &region, &source)? {
                    exposed.push(GeomWithData::new(fragment, land_left));
                }
            }
        }
        if exposed.is_empty() {
            return Err(ShoreError::NoExposedShore);
        }
        Ok(Self {
            region,
            edges: RTree::bulk_load(exposed),
        })
    }

    /// Return dry distance as positive, wet distance as negative and shore as zero.
    pub fn signed_distance(&self, point: HorizontalPoint) -> Option<f64> {
        let point = xy(point)?;
        let (edge, distance_2) = self.edges.nearest_neighbor_with_distance_2(point)?;
        if distance_2 == 0.0 {
            return Some(0.0);
        }
        let line = edge.geom();
        let fraction = parameter(line, point);
        let land = if 0.0 < fraction && fraction < 1.0 {
            let side = cross(sub(line.to, line.from), sub(point, line.from));
            (side > 0.0) == edge.data
        } else {
            // An endpoint can be nearest from either side of either adjacent edge.
            self.region.land_at(point)
        };
        let distance = distance_2.sqrt();
        Some(if land { distance } else { -distance })
    }

    /// Signed distance to the synthetic island boundary, ignoring inland water.
    pub(crate) fn signed_island_distance(&self, point: HorizontalPoint) -> Option<f64> {
        let point = xy(point)?;
        let island = &self.region.island;
        let squared = std::iter::once(&island.outer)
            .chain(&island.holes)
            .filter_map(|ring| ring.edges.nearest_neighbor_with_distance_2(point))
            .map(|(_, distance)| distance)
            .min_by(f64::total_cmp)?;
        let distance = squared.sqrt();
        Some(if island.contains(point) {
            distance
        } else {
            -distance
        })
    }

    /// Evaluate a continuous fallback surface against the common Y=0 water plane.
    pub fn height(&self, point: HorizontalPoint) -> Option<f64> {
        fallback_height(point, self.signed_distance(point)?)
    }

    /// Check the island boundary, including river corridors and bridges.
    pub fn within_island(&self, point: HorizontalPoint) -> bool {
        xy(point).is_some_and(|point| self.region.island.contains(point))
    }

    /// Split a source line only at the island boundary, keeping its original direction.
    pub fn clip_to_island(&self, points: &[HorizontalPoint]) -> Option<Vec<Vec<HorizontalPoint>>> {
        let points = points.iter().copied().map(xy).collect::<Option<Vec<_>>>()?;
        let border = &self.region.island;
        let mut runs = Vec::new();
        let mut current = Vec::new();
        let mut finish = |line: &mut Vec<_>| {
            if line.len() > 1 {
                runs.push(std::mem::take(line));
            }
        };
        for pair in points.windows(2).filter(|pair| pair[0] != pair[1]) {
            let segment = Segment::new(pair[0], pair[1]);
            let mut splits = vec![0.0, 1.0];
            for ring in std::iter::once(&border.outer).chain(&border.holes) {
                for edge in ring
                    .edges
                    .locate_in_envelope_intersecting(segment.envelope())
                {
                    add_intersections(&segment, edge, &mut splits);
                }
            }
            splits.sort_unstable_by(f64::total_cmp);
            splits.dedup_by(|a, b| (*a - *b).abs() <= PARAMETER_SLOP);
            let position = |fraction| {
                let [x_m, z_m] = match fraction {
                    0.0 => pair[0],
                    1.0 => pair[1],
                    _ => point_at(&segment, fraction),
                };
                HorizontalPoint { x_m, z_m }
            };
            for split in splits.windows(2) {
                if !border.contains(point_at(&segment, (split[0] + split[1]) * 0.5)) {
                    finish(&mut current);
                    continue;
                }
                let start = position(split[0]);
                if current.last() != Some(&start) {
                    finish(&mut current);
                    current.push(start);
                }
                current.push(position(split[1]));
            }
        }
        finish(&mut current);
        Some(runs)
    }
}

struct Region {
    island: IndexedPolygon,
    waters: Vec<IndexedPolygon>,
    water_bounds: RTree<IndexedBounds>,
}

impl Region {
    fn new(
        island: &Polygon,
        inland_water: &[Polygon],
    ) -> Result<(Self, RTree<Segment>), ShoreError> {
        let mut segments = Vec::new();
        let island = IndexedPolygon::new(island, &mut segments)?;
        let waters = inland_water
            .iter()
            .map(|water| IndexedPolygon::new(water, &mut segments))
            .collect::<Result<Vec<_>, _>>()?;
        let water_bounds = RTree::bulk_load(
            waters
                .iter()
                .enumerate()
                .map(|(index, polygon)| {
                    GeomWithData::new(Rectangle::from_aabb(polygon.outer.bounds), index)
                })
                .collect(),
        );
        let region = Self {
            island,
            waters,
            water_bounds,
        };
        Ok((region, RTree::bulk_load(segments)))
    }

    fn land_at(&self, point: Point) -> bool {
        self.island.contains(point)
            && !self
                .water_bounds
                .locate_in_envelope_intersecting(AABB::from_point(point))
                .any(|entry| self.waters[entry.data].contains(point))
    }
}

struct IndexedPolygon {
    outer: IndexedRing,
    holes: Vec<IndexedRing>,
}

impl IndexedPolygon {
    fn new(polygon: &Polygon, segments: &mut Vec<Segment>) -> Result<Self, ShoreError> {
        Ok(Self {
            outer: IndexedRing::new(&polygon.outer, segments)?,
            holes: polygon
                .holes
                .iter()
                .map(|ring| IndexedRing::new(ring, segments))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }

    fn contains(&self, point: Point) -> bool {
        self.outer.contains(point) && !self.holes.iter().any(|ring| ring.contains(point))
    }
}

struct IndexedRing {
    bounds: AABB<Point>,
    edges: RTree<Segment>,
}

impl IndexedRing {
    fn new(ring: &[HorizontalPoint], source: &mut Vec<Segment>) -> Result<Self, ShoreError> {
        if ring.len() < 4 {
            return Err(ShoreError::DegenerateRing);
        }
        let points = ring.iter().copied().map(xy).collect::<Option<Vec<_>>>();
        let points = points.ok_or(ShoreError::InvalidCoordinate)?;
        if points.first() != points.last() {
            return Err(ShoreError::UnclosedRing);
        }
        let origin = points[0];
        let mut area = 0.0;
        let mut edges = Vec::with_capacity(points.len() - 1);
        for pair in points.windows(2) {
            let edge = Segment::new(pair[0], pair[1]);
            area += cross(sub(edge.from, origin), sub(edge.to, origin));
            if edge.length_2() != 0.0 {
                edges.push(edge);
            }
        }
        if !area.is_finite() || area == 0.0 || edges.len() < 3 {
            return Err(ShoreError::DegenerateRing);
        }
        let bounds = AABB::from_points(&points);
        source.extend_from_slice(&edges);
        Ok(Self {
            bounds,
            edges: RTree::bulk_load(edges),
        })
    }

    fn contains(&self, point: Point) -> bool {
        if !self.bounds.contains_point(&point) {
            return false;
        }
        let ray = AABB::from_corners(point, [self.bounds.upper()[0], point[1]]);
        self.edges
            .locate_in_envelope_intersecting(ray)
            .fold(false, |inside, edge| {
                let [x, z] = point;
                let [ax, az] = edge.from;
                let [bx, bz] = edge.to;
                let crosses = (az > z) != (bz > z) && ax + (z - az) / (bz - az) * (bx - ax) > x;
                inside ^ crosses
            })
    }
}

// Slop of a few representable parameter values for shared endpoints.
const PARAMETER_SLOP: f64 = 8.0 * f64::EPSILON;

fn add_intersections(edge: &Segment, other: &Segment, cuts: &mut Vec<f64>) {
    let dir = sub(edge.to, edge.from);
    let other_dir = sub(other.to, other.from);
    let offset = sub(other.from, edge.from);
    let determinant = cross(dir, other_dir);
    let within = |t| (-PARAMETER_SLOP..=1.0 + PARAMETER_SLOP).contains(&t);
    if determinant != 0.0 {
        // A shared endpoint is already a cut at parameter zero or one.
        if [other.from, other.to]
            .into_iter()
            .any(|point| point == edge.from || point == edge.to)
        {
            return;
        }
        let t = cross(offset, other_dir) / determinant;
        let u = cross(offset, dir) / determinant;
        if within(t) && within(u) {
            cuts.push(t.clamp(0.0, 1.0));
        }
    } else if cross(offset, dir) == 0.0 {
        for p in [other.from, other.to] {
            let t = parameter(edge, p);
            if within(t) {
                cuts.push(t.clamp(0.0, 1.0));
            }
        }
    }
}

fn exposed_side(
    edge: &Segment,
    part: &Segment,
    region: &Region,
    source: &RTree<Segment>,
) -> Result<Option<bool>, ShoreError> {
    let midpoint = point_at(part, 0.5);
    let dir = sub(edge.to, edge.from);
    let length = edge.length_2().sqrt();
    // The segment arrangement has constant membership on each side of
    // this open fragment. Keep the probes inside its nearest other edge.
    let step = source
        .nearest_neighbor_iter_with_distance_2(midpoint)
        .find(|(other, _)| {
            cross(dir, sub(other.to, other.from)) != 0.0
                || cross(dir, sub(other.from, edge.from)) != 0.0
        })
        .map_or(f64::INFINITY, |(_, distance_2)| distance_2.sqrt() * 0.25)
        .min(part.length_2().sqrt() * 0.125);
    let offset = [-dir[1] / length * step, dir[0] / length * step];
    let left = [midpoint[0] + offset[0], midpoint[1] + offset[1]];
    let right = sub(midpoint, offset);
    if left == midpoint || right == midpoint {
        return Err(ShoreError::AmbiguousIntersection);
    }
    let land_left = region.land_at(left);
    let land_right = region.land_at(right);
    Ok((land_left != land_right).then_some(land_left))
}

fn point_at(edge: &Segment, fraction: f64) -> Point {
    match fraction {
        0.0 => edge.from,
        1.0 => edge.to,
        fraction => {
            let dir = sub(edge.to, edge.from);
            [
                dir[0].mul_add(fraction, edge.from[0]),
                dir[1].mul_add(fraction, edge.from[1]),
            ]
        }
    }
}

fn parameter(edge: &Segment, point: Point) -> f64 {
    let [x, z] = sub(point, edge.from);
    let [dx, dz] = sub(edge.to, edge.from);
    (x * dx + z * dz) / edge.length_2()
}

fn cross([ax, az]: Point, [bx, bz]: Point) -> f64 {
    ax * bz - az * bx
}

fn sub([ax, az]: Point, [bx, bz]: Point) -> Point {
    [ax - bx, az - bz]
}

fn xy(point: HorizontalPoint) -> Option<Point> {
    let coords = [point.x_m, point.z_m];
    // Bound intermediate squared distances, well above the WGS84 map scale.
    let max = f64::MAX.sqrt() / 4.0;
    coords.iter().all(|p| p.abs() <= max).then_some(coords)
}
