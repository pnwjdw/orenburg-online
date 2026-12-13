//! Cut integrated sidewalk ribbons at actual, same-grade OSM road joins.

use super::{NEAR_LEVELS, borrowed, flag, invalid, point_mm, value};
use crate::{
    extract::CityExtract, material::MapMaterial, meshes::Triangles, tags::road_width,
    tile_builder::Tiles, tile_mesh::WorldVertex, ways::WayUse,
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::{collections::BTreeMap, io};

pub(super) const CURB_MM: i32 = 150;

// Compare the grades under the curb, allowing for different DEM interpolation
// along the two ways. Overlapping grades farther apart retain both surfaces.
const GRADE_TOLERANCE_MM: f64 = 150.0;

type Face = [WorldVertex; 3];
type Envelope = AABB<[f64; 2]>;
type IndexedRoad = GeomWithData<Rectangle<[f64; 2]>, (i64, Face)>;
type Vertex = [f64; 3];
type Polygon = Vec<Vertex>;

#[derive(Clone, Copy)]
struct Link {
    other: i64,
    zone: Envelope,
}

struct Node {
    at: [i32; 2],
    ways: BTreeMap<i64, i32>,
}

#[derive(Default)]
pub(super) struct Junctions {
    by_way: BTreeMap<i64, Vec<Link>>,
    roads: Vec<IndexedRoad>,
    sidewalks: Vec<(i64, Face)>,
}

impl Junctions {
    pub(super) fn new(city: &CityExtract) -> io::Result<Self> {
        let mut nodes = BTreeMap::<(i64, i32), Node>::new();
        for (&id, way) in &city.ways {
            let tags = borrowed(&way.tags);
            if !way.geometry.uses.contains(&WayUse::Road)
                || flag(&tags, "bridge")
                || flag(&tags, "tunnel")
                || value(&tags, "highway") == Some("raceway")
            {
                continue;
            }
            let Some(width) = road_width(&tags, true).filter(|width| width.lanes > 0) else {
                continue;
            };
            let Ok(layer) = value(&tags, "layer").unwrap_or("0").trim().parse::<i32>() else {
                continue;
            };
            if way.geometry.source_nodes.len() != way.geometry.positions.len() {
                return Err(invalid("OSM node IDs do not match the road positions"));
            }
            // Ribbon miters are bounded to two outer half-widths. Keep clipping
            // within that neighbourhood; the distant approaches remain exact.
            let reach = (1_000.0
                * (width.carriageway + 2.0 * width.sidewalks[0].max(width.sidewalks[1])))
            .ceil() as i32;
            for (&source, &position) in way
                .geometry
                .source_nodes
                .iter()
                .zip(&way.geometry.positions)
            {
                let point = point_mm(position)?;
                let at = [point.x, point.z];
                let entry = nodes.entry((source, layer)).or_insert_with(|| Node {
                    at,
                    ways: BTreeMap::new(),
                });
                if entry.at != at {
                    return Err(invalid("one OSM node has two road positions"));
                }
                entry.ways.insert(id, reach);
            }
        }

        let mut junctions = Self::default();
        for node in nodes.values().filter(|node| node.ways.len() > 1) {
            for (&owner, &width) in &node.ways {
                for (&other, &other_width) in &node.ways {
                    if owner != other {
                        let radius = f64::from(width.max(other_width));
                        let zone = AABB::from_corners(
                            node.at.map(|coordinate| f64::from(coordinate) - radius),
                            node.at.map(|coordinate| f64::from(coordinate) + radius),
                        );
                        junctions
                            .by_way
                            .entry(owner)
                            .or_default()
                            .push(Link { other, zone });
                    }
                }
            }
        }
        Ok(junctions)
    }

    pub(super) fn record_road(&mut self, way: i64, carriageway: &[Face]) {
        let Some(links) = self.by_way.get(&way) else {
            return;
        };
        for &face in carriageway {
            let bounds = envelope(face);
            if links.iter().any(|link| intersects(bounds, link.zone)) {
                self.roads
                    .push(GeomWithData::new(Rectangle::from_aabb(bounds), (way, face)));
            }
        }
    }

    pub(super) fn defer_sidewalk(&mut self, way: i64, face: Face) -> bool {
        let bounds = envelope(face);
        if self
            .by_way
            .get(&way)
            .is_none_or(|links| !links.iter().any(|link| intersects(bounds, link.zone)))
        {
            return false;
        }
        self.sidewalks.push((way, face));
        true
    }

    pub(super) fn emit(self, tiles: &mut Tiles) -> io::Result<()> {
        let road_index = RTree::bulk_load(self.roads);
        for (way, walk) in self.sidewalks {
            let bounds = envelope(walk);
            let mut roads = road_index
                .locate_in_envelope_intersecting(bounds)
                .map(|entry| entry.data)
                .collect::<Vec<_>>();
            roads.sort_unstable();
            roads.dedup();

            let cuts = self
                .by_way
                .get(&way)
                .into_iter()
                .flatten()
                .filter(|link| intersects(bounds, link.zone))
                .flat_map(|link| {
                    roads
                        .iter()
                        .filter_map(|&(id, road)| (id == link.other).then_some((road, link.zone)))
                });
            for face in trim(walk, cuts) {
                tiles.triangle(face, MapMaterial::Sidewalk as u16, NEAR_LEVELS, true)?;
            }
        }
        Ok(())
    }
}

fn envelope(face: Face) -> Envelope {
    AABB::from_points(&face.map(|[x, _, z]| [f64::from(x), f64::from(z)]))
}

fn intersects(first: Envelope, second: Envelope) -> bool {
    (0..2).all(|axis| {
        first.lower()[axis] <= second.upper()[axis] && first.upper()[axis] >= second.lower()[axis]
    })
}

fn cross_xz(a: Vertex, b: Vertex, c: Vertex) -> f64 {
    (b[0] - a[0]) * (c[2] - a[2]) - (b[2] - a[2]) * (c[0] - a[0])
}

#[derive(Clone, Copy)]
struct HalfPlane {
    anchor: [f64; 2],
    inward: [f64; 2],
    minimum: f64,
}

impl HalfPlane {
    fn signed(self, [x, _, z]: Vertex) -> f64 {
        self.inward[0] * (x - self.anchor[0]) + self.inward[1] * (z - self.anchor[1]) - self.minimum
    }
}

struct HeightPlane {
    at: Vertex,
    slope: [f64; 2],
}

impl HeightPlane {
    fn new([a, b, c]: [Vertex; 3]) -> Option<Self> {
        let area = cross_xz(a, b, c);
        (area != 0.0).then(|| Self {
            at: a,
            slope: [
                ((b[1] - a[1]) * (c[2] - a[2]) - (c[1] - a[1]) * (b[2] - a[2])) / area,
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / area,
            ],
        })
    }

    fn height(&self, [x, _, z]: Vertex) -> f64 {
        self.at[1] + self.slope[0] * (x - self.at[0]) + self.slope[1] * (z - self.at[2])
    }
}

fn road_edges(road: [Vertex; 3]) -> [HalfPlane; 3] {
    let winding = cross_xz(road[0], road[1], road[2]).signum();
    std::array::from_fn(|i| {
        let [x, _, z] = road[i];
        let [other_x, _, other_z] = road[(i + 1) % 3];
        HalfPlane {
            anchor: [x, z],
            inward: [(z - other_z) * winding, (other_x - x) * winding],
            minimum: 0.0,
        }
    })
}

fn cutter(road: Face, zone: Envelope, walk: &HeightPlane) -> Option<[HalfPlane; 9]> {
    let road = road.map(|vertex| vertex.map(f64::from));
    let edges = road_edges(road);
    let low = zone.lower();
    let high = zone.upper();
    let bounds = [[1.0, 0.0], [0.0, 1.0]].map(|axis| {
        [
            HalfPlane {
                anchor: low,
                inward: axis,
                minimum: 0.0,
            },
            HalfPlane {
                anchor: high,
                inward: axis.map(|n| -n),
                minimum: 0.0,
            },
        ]
    });
    let road = HeightPlane::new(road)?;
    let offset = walk.at[1] - f64::from(CURB_MM) - road.height(walk.at);
    let slope = std::array::from_fn::<_, 2, _>(|i| walk.slope[i] - road.slope[i]);
    let grade = [1.0, -1.0].map(|sign| HalfPlane {
        anchor: [walk.at[0], walk.at[2]],
        inward: slope.map(|value| value * sign),
        minimum: -GRADE_TOLERANCE_MM - sign * offset,
    });
    Some([
        edges[0],
        edges[1],
        edges[2],
        bounds[0][0],
        bounds[0][1],
        bounds[1][0],
        bounds[1][1],
        grade[0],
        grade[1],
    ])
}

fn split(points: &[Vertex], plane: HalfPlane) -> [Polygon; 2] {
    let mut parts: [Polygon; 2] = std::array::from_fn(|_| Vec::with_capacity(points.len() + 1));
    for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
        let before = plane.signed(a);
        let after = plane.signed(b);
        parts[usize::from(before < 0.0)].push(a);
        if (before < 0.0) != (after < 0.0) {
            let t = before / (before - after);
            let point = std::array::from_fn(|i| (b[i] - a[i]).mul_add(t, a[i]));
            for part in &mut parts {
                part.push(point);
            }
        }
    }
    parts
}

fn has_area(points: &[Vertex]) -> bool {
    points.first().is_some_and(|&first| {
        points[1..]
            .windows(2)
            .any(|e| cross_xz(first, e[0], e[1]).abs() > 1e-7)
    })
}

fn subtract(original: Polygon, hull: &[HalfPlane]) -> Vec<Polygon> {
    let mut inside = original.clone();
    let mut outside = Vec::new();
    for &plane in hull {
        let [keep, reject] = split(&inside, plane);
        if !has_area(&keep) {
            return vec![original];
        }
        if has_area(&reject) {
            outside.push(reject);
        }
        inside = keep;
    }
    outside
}

// The boolean operation stays in its existing f64 space. Render and collision
// vertices share one integer height ceiling at the final rounded X/Z.
struct SourcePlane {
    origin: [i128; 3],
    denominator: i128,
    rise: [i128; 2],
}

impl SourcePlane {
    fn new(face: Face) -> Option<Self> {
        let [origin, second, third] = face.map(|point| point.map(i128::from));
        let u: [i128; 3] = std::array::from_fn(|i| second[i] - origin[i]);
        let v: [i128; 3] = std::array::from_fn(|i| third[i] - origin[i]);
        let area = u[0] * v[2] - u[2] * v[0];
        let sign = area.signum();
        (area != 0).then_some(Self {
            origin,
            denominator: area.abs(),
            rise: [
                (u[1] * v[2] - u[2] * v[1]) * sign,
                (u[0] * v[1] - u[1] * v[0]) * sign,
            ],
        })
    }

    fn round_fragment(&self, point: Vertex) -> Option<WorldVertex> {
        let mut rounded = point.map(|coordinate| coordinate.round() as i32);
        let [x, y, z] = rounded.map(i128::from);
        let rise = self.rise[0] * (x - self.origin[0]) + self.rise[1] * (z - self.origin[2]);
        let top = self.origin[1] + rise.div_euclid(self.denominator);
        // A cut can get a fraction of a millimetre higher after independent
        // coordinate rounding. Keep nearest X/Z and only lower that Y when needed.
        // For |dY/dX| + |dY/dZ| <= 1 this changes the nearest Y by at most one mm.
        // If rounding just beyond a steep edge leaves no representable Y
        // below the plane, omit this generated corner, not the source face.
        rounded[1] = i32::try_from(y.min(top)).ok()?;
        Some(rounded)
    }
}

fn trim(walk: Face, cuts: impl Iterator<Item = (Face, Envelope)>) -> Triangles {
    let original = walk.map(|vertex| vertex.map(f64::from));
    let Some(base) = HeightPlane::new(original) else {
        return vec![walk];
    };
    let mut pieces = vec![original.to_vec()];
    for (road, zone) in cuts {
        if let Some(hull) = cutter(road, zone, &base) {
            pieces = pieces
                .into_iter()
                .flat_map(|piece| subtract(piece, &hull))
                .collect();
        }
    }
    fragments(walk, original, pieces)
}

pub(super) fn trim_flat_road(road: Face, cutters: &[Face], offset_mm: i32) -> Triangles {
    let y = road[0][1];
    if road.iter().any(|vertex| vertex[1] != y) {
        return vec![road];
    }
    trim_projected_road(
        road,
        cutters
            .iter()
            .copied()
            .filter(|cut| cut.iter().all(|vertex| vertex[1] == y - offset_mm)),
    )
}

/// Remove the exact projected footprint of admitted higher-priority road surfaces.
pub(super) fn trim_projected_road(road: Face, cutters: impl Iterator<Item = Face>) -> Triangles {
    let original = road.map(|vertex| vertex.map(f64::from));
    let bounds = envelope(road);
    let mut pieces = vec![original.to_vec()];
    for cut in cutters {
        if !intersects(bounds, envelope(cut)) {
            continue;
        }
        let triangle = cut.map(|vertex| vertex.map(f64::from));
        let [a, b, c] = triangle;
        if cross_xz(a, b, c) != 0.0 {
            let hull = road_edges(triangle);
            pieces = pieces
                .into_iter()
                .flat_map(|piece| subtract(piece, &hull))
                .collect();
        }
    }
    fragments(road, original, pieces)
}

fn fragments(walk: Face, original: [Vertex; 3], pieces: Vec<Polygon>) -> Triangles {
    if pieces.len() == 1 && pieces[0] == original {
        return vec![walk];
    }
    let Some(source) = SourcePlane::new(walk) else {
        return vec![walk];
    };
    let mut faces = Vec::new();
    for polygon in pieces {
        let quantized = polygon
            .into_iter()
            .filter_map(|point| source.round_fragment(point))
            .collect::<Vec<_>>();
        if let Some((&start, rest)) = quantized.split_first() {
            faces.extend(rest.windows(2).filter_map(|pair| {
                let face = [start, pair[0], pair[1]];
                let [a, b, c] = face.map(|vertex| vertex.map(f64::from));
                (cross_xz(a, b, c) != 0.0).then_some(face)
            }));
        }
    }
    faces
}
