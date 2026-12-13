//! Recover the original pedestrian surface at the signed Invertor fork.

use super::{CityExtract, MapMaterial, PointMm, Tile, WayUse, WorldVertex, invalid};
use crate::{
    chunks::{CHUNK_MM, ChunkId},
    tile_data::{Facet, encode},
};
use sha2::{Digest, Sha256};
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation as _};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const TILE: ChunkId = ChunkId { x: 12, z: -18 };
const SOURCE_TILE: &str = "9a9a8a1a6a8971e11e73a1ebd341944861d46e08574ce8a69b4029df3b16ff0d";
const STOP: i64 = 2_442_337_679;
type SourceWay = (i64, &'static [i64], &'static [[i32; 2]]);
const SOURCE_WAYS: [SourceWay; 3] = [
    (
        1_420_138_489,
        &[
            13_049_683_889,
            13_049_683_890,
            13_049_683_891,
            13_049_683_892,
            13_049_683_893,
        ],
        &[
            [3_191_582, -4_428_516],
            [3_113_010, -4_433_918],
            [3_101_545, -4_426_167],
            [3_094_705, -4_422_658],
            [3_084_897, -4_423_387],
        ],
    ),
    (
        1_420_138_491,
        &[13_049_683_893, 13_049_693_409, 3_621_354_840],
        &[
            [3_084_897, -4_423_387],
            [3_095_911, -4_390_382],
            [3_119_812, -4_318_731],
        ],
    ),
    (
        1_420_138_492,
        &[13_049_683_893, 13_049_683_895, 13_049_683_896],
        &[
            [3_084_897, -4_423_387],
            [3_076_031, -4_406_959],
            [3_073_794, -4_399_169],
        ],
    ),
];
// Exact cohesive corridor on the target way and the first two joined legs.
// These ordinals are used only after rehashing the complete original tile.
const ROAD_FACES: [usize; 10] = [1075, 1076, 1077, 1078, 1079, 1080, 1118, 1119, 1141, 1142];
const GUARD: [[i32; 2]; 2] = [[7_800, 179_400], [31_600, 192_800]];
const CLEARANCE_MM: f64 = 25.0;
const SHOULDER_MM: f64 = 1_200.0;
const STATION_MM: usize = 450;
const RESAMPLE_MM: f64 = SHOULDER_MM + 2.0 * STATION_MM as f64;

type Face = [WorldVertex; 3];
type Point = Point2<f64>;
type Mesh = ConstrainedDelaunayTriangulation<Point>;
type Changes = BTreeMap<Face, Vec<Facet>>;

pub(super) fn apply(city: &CityExtract, tiles: &mut [Tile]) -> io::Result<()> {
    if !verified(city) {
        return Ok(());
    }
    let tile = tiles
        .iter_mut()
        .find(|tile| tile.id == TILE)
        .ok_or_else(|| invalid("OSM 1420138489: отсутствует тайл пешеходной дорожки"))?;
    reshape(tile)
}

fn verified(city: &CityExtract) -> bool {
    let project = |point| PointMm::from_projection(point).map(|p| [p.x, p.z]);
    city.header.timestamp == Some(1_795_555_283)
        && city.points.get(&STOP).is_some_and(|stop| {
            project(stop.position) == Some([3_089_506, -4_431_501])
                && stop
                    .tags
                    .iter()
                    .any(|(k, v)| k == "public_transport" && v == "platform")
        })
        && SOURCE_WAYS.into_iter().all(|(id, nodes, points)| {
            city.ways.get(&id).is_some_and(|way| {
                way.tags.len() == 1
                    && way
                        .tags
                        .iter()
                        .any(|(k, v)| k == "highway" && v == "footway")
                    && way.geometry.uses.contains(&WayUse::Road)
                    && way.geometry.source_nodes.as_slice() == nodes
                    && way
                        .geometry
                        .positions
                        .iter()
                        .copied()
                        .map(project)
                        .eq(points.iter().copied().map(Some))
            })
        })
}

pub(super) fn reshape(tile: &mut Tile) -> io::Result<()> {
    if tile.id != TILE || format!("{:x}", Sha256::digest(encode(tile)?)) != SOURCE_TILE {
        return Err(invalid("OSM 1420138489: изменены исходный тайл или опоры"));
    }
    let roads = ROAD_FACES
        .into_iter()
        .map(|ordinal| {
            let face = tile.lods[0]
                .get(ordinal)
                .filter(|face| {
                    face.material == MapMaterial::Road as u16
                        && tile.collision.contains(&face.triangle)
                })
                .ok_or_else(|| invalid("OSM 1420138489: не найдена грань исходной дорожки"))?;
            Ok(face.triangle)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let [near, medium, far] = tile.lods.each_ref().map(|lod| refine(lod, &roads));
    let [near, medium, far] = [near?, medium?, far?];
    for &source in near.keys() {
        if tile
            .collision
            .iter()
            .filter(|&&face| face == source)
            .count()
            != 1
        {
            return Err(invalid(
                "OSM 1420138489: не найдена уникальная исходная коллизия",
            ));
        }
    }
    for (lod, changes) in tile.lods.iter_mut().zip([&near, &medium, &far]) {
        let original = std::mem::take(lod);
        for face in original {
            if ground(face.material)
                && let Some(fragments) = changes.get(&face.triangle)
            {
                lod.extend(fragments.iter().cloned());
            } else {
                lod.push(face);
            }
        }
    }
    let original = std::mem::take(&mut tile.collision);
    for face in original {
        if let Some(fragments) = near.get(&face) {
            tile.collision
                .extend(fragments.iter().map(|facet| facet.triangle));
        } else {
            tile.collision.push(face);
        }
    }
    Ok(())
}

fn ground(material: u16) -> bool {
    material == MapMaterial::Terrain as u16 || material == MapMaterial::Green as u16
}
fn horizontal([x, _, z]: WorldVertex) -> Point {
    Point::new(f64::from(x), f64::from(z))
}
fn delta(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}
fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}
fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}
fn signed_area([a, b, c]: Face) -> i64 {
    i64::from(b[2] - a[2]) * i64::from(c[0] - a[0])
        - i64::from(b[0] - a[0]) * i64::from(c[2] - a[2])
}

fn height(face: Face, point: Point) -> Option<f64> {
    let [a, b, c] = face.map(horizontal);
    let [b, c, q] = [b, c, point].map(|other| delta(other, a));
    let area = cross(b, c);
    if area == 0.0 {
        return None;
    }
    let u = cross(q, c) / area;
    let v = cross(b, q) / area;
    (u >= -1e-8 && v >= -1e-8 && u + v <= 1.0 + 1e-8).then(|| {
        let [a, b, c] = face.map(|p| f64::from(p[1]));
        (b - a).mul_add(u, (c - a).mul_add(v, a))
    })
}

fn rim(face: Face, point: Point) -> (f64, f64) {
    let [a, b, c] = face;
    let nearest = |[lo, hi]: [WorldVertex; 2]| {
        let a = horizontal(lo);
        let d = delta(horizontal(hi), a);
        let t = (dot(delta(point, a), d) / dot(d, d)).clamp(0.0, 1.0);
        let q = Point::new(d.x.mul_add(t, a.x), d.y.mul_add(t, a.y));
        (
            point.distance_2(q),
            f64::from(hi[1] - lo[1]).mul_add(t, f64::from(lo[1])),
        )
    };
    let candidates = [[a, b], [b, c], [c, a]].map(nearest);
    candidates
        .into_iter()
        .fold((f64::INFINITY, 0.0), |a, b| if a.0 <= b.0 { a } else { b })
}

fn reshape_y(roads: &[Face], point: Point, ground: f64) -> f64 {
    // Clear the lowest exact covering layer where original footways overlap.
    let exact = roads
        .iter()
        .filter_map(|&r| height(r, point))
        .reduce(f64::min);
    if let Some(road) = exact {
        return ground.min(road - CLEARANCE_MM);
    }
    roads.iter().fold(ground, |floor, &road| {
        let (distance_squared, rim_y) = rim(road, point);
        if distance_squared >= SHOULDER_MM * SHOULDER_MM {
            return floor;
        }
        let t = 1.0 - distance_squared.sqrt() / SHOULDER_MM;
        let strength = t * t * (3.0 - 2.0 * t);
        floor.min(
            (rim_y.min(ground + CLEARANCE_MM) - CLEARANCE_MM - ground).mul_add(strength, ground),
        )
    })
}

fn local_guard(p: Point) -> bool {
    (f64::from(GUARD[0][0])..=f64::from(GUARD[1][0])).contains(&p.x)
        && (f64::from(GUARD[0][1])..=f64::from(GUARD[1][1])).contains(&p.y)
}
fn conform(
    mesh: &mut Mesh,
    points: impl IntoIterator<Item = Point>,
    edges: impl IntoIterator<Item = [usize; 2]>,
) -> io::Result<()> {
    let handles = points
        .into_iter()
        .map(|point| {
            mesh.insert(point)
                .map_err(|error| invalid(format!("OSM 1420138489: точка рельефа {error:?}")))
        })
        .collect::<io::Result<Vec<_>>>()?;
    for [a, b] in edges {
        mesh.add_constraint_and_split(handles[a], handles[b], |point| point);
    }
    Ok(())
}

fn refine_junction_shoulder(mesh: &mut Mesh, roads: &[Face]) -> io::Result<()> {
    // The signed footways split at this node. Integer stations away from the
    // exact constraints keep the shoulder from spanning adjacent path planes.
    const FORK: Point = Point::new(12_897.0, 184_613.0);
    const MAX_DISTANCE: f64 = 2_800.0;
    const EDGE_DISTANCE: f64 = 22.0;
    for z in (181_900..187_420).step_by(85) {
        for x in (10_150..15_740).step_by(85) {
            let point = horizontal([x, 0, z]);
            if point.distance_2(FORK) > MAX_DISTANCE * MAX_DISTANCE
                || roads
                    .iter()
                    .any(|&road| rim(road, point).0 < EDGE_DISTANCE * EDGE_DISTANCE)
            {
                continue;
            }
            mesh.insert(point)
                .map_err(|error| invalid(format!("OSM 1420138489: опора развилки {error:?}")))?;
        }
    }
    Ok(())
}

fn refine(lod: &[Facet], roads: &[Face]) -> io::Result<Changes> {
    let source = lod
        .iter()
        .filter(|face| ground(face.material))
        .collect::<Vec<_>>();
    let mut points = Vec::new();
    let mut index = BTreeMap::new();
    let mut edges = BTreeSet::new();
    for face in &source {
        let ids = face.triangle.map(|[x, _, z]| {
            *index.entry([x, z]).or_insert_with(|| {
                let index = points.len();
                points.push(Point::new(f64::from(x), f64::from(z)));
                index
            })
        });
        let [a, b, c] = ids;
        for [p, q] in [[a, b], [b, c], [c, a]] {
            edges.insert([p.min(q), p.max(q)]);
        }
    }
    let mut mesh = Mesh::try_bulk_load_cdt(points, edges.iter().copied().collect(), |_| {})
        .map_err(|error| invalid(format!("OSM 1420138489: исходная сетка {error:?}")))?;
    if mesh.num_vertices() != index.len() || mesh.num_constraints() != edges.len() {
        return Err(invalid("OSM 1420138489: неполная исходная сетка"));
    }
    let [[x0, z0], [x1, z1]] = GUARD;
    conform(
        &mut mesh,
        [[x0, z0], [x0, z1], [x1, z1], [x1, z0]].map(|[x, z]| horizontal([x, 0, z])),
        [[0, 1], [1, 2], [2, 3], [3, 0]],
    )?;
    for &road in roads {
        conform(&mut mesh, road.map(horizontal), [[0, 1], [1, 2], [2, 0]])?;
    }
    // Constrained road edges give exact footprint ownership; interior samples
    // include a ring of original, unchanged heights to stop falloff blending
    // into the surrounding coarse ground.
    for z in (z0 + 100..z1).step_by(STATION_MM) {
        for x in (x0 + 100..x1).step_by(STATION_MM) {
            let point = horizontal([x, 0, z]);
            if roads
                .iter()
                .any(|&face| rim(face, point).0 < RESAMPLE_MM.powi(2))
            {
                mesh.insert(point)
                    .map_err(|error| invalid(format!("OSM 1420138489: скат {error:?}")))?;
            }
        }
    }
    refine_junction_shoulder(&mut mesh, roads)?;
    let origin = |point| {
        source
            .iter()
            .find_map(|&f| Some((f, height(f.triangle, point)?)))
    };
    let mut quantized = Vec::new();
    let mut heights = BTreeMap::new();
    for vertex in mesh.vertices() {
        let point = vertex.position();
        let Some((_, base)) = origin(point) else {
            return Err(invalid("OSM 1420138489: отсутствует исходная опора"));
        };
        let value = if local_guard(point) {
            reshape_y(roads, point, base)
        } else {
            base
        };
        if value <= 0.0 && local_guard(point) {
            return Err(invalid("OSM 1420138489: обработка затронула берег"));
        }
        let p = [point.x.round() as i32, point.y.round() as i32];
        quantized.push(p);
        heights
            .entry(p)
            .and_modify(|y: &mut i32| *y = (*y).min(value.round() as i32))
            .or_insert(value.round() as i32);
    }
    let mut seams = BTreeMap::new();
    let mut output = BTreeMap::<Face, Vec<Facet>>::new();
    for face in mesh.inner_faces() {
        let vertices = face.vertices();
        let [a, b, c] = vertices.map(|vertex| vertex.position());
        let Some((parent, _)) =
            origin(Point::new((a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0))
        else {
            return Err(invalid("OSM 1420138489: грань вышла за исходную сетку"));
        };
        let mut triangle = vertices.map(|vertex| {
            let [x, z] = quantized[vertex.index()];
            [x, heights[&[x, z]], z]
        });
        triangle.swap(1, 2);
        if signed_area(triangle) == 0 {
            remember_collinear_knot(&mut seams, triangle);
            continue;
        }
        output.entry(parent.triangle).or_default().push(Facet {
            material: parent.material,
            triangle,
        });
    }
    if !seams.is_empty() {
        for faces in output.values_mut() {
            stitch_quantized_edges(faces, &seams);
        }
    }
    require_sheet(&source, &output)?;
    let sorted = |mut face: Face| {
        face.sort_unstable();
        face
    };
    output.retain(|parent, fragments| {
        !matches!(fragments.as_slice(), [f] if sorted(*parent) == sorted(f.triangle))
    });
    Ok(output)
}

fn remember_collinear_knot(
    seams: &mut BTreeMap<[WorldVertex; 2], BTreeSet<WorldVertex>>,
    mut points: Face,
) {
    points.sort_unstable_by_key(|&[x, _, z]| [x, z]);
    let [a, knot, b] = points;
    if [a[0], a[2]] != [knot[0], knot[2]] && [b[0], b[2]] != [knot[0], knot[2]] {
        seams.entry([a.min(b), a.max(b)]).or_default().insert(knot);
    }
}

// Millimetre quantization can collapse a tiny constrained triangle to three
// collinear vertices. Keep its middle knot in the neighbouring long edge so
// the quantized left and right sheets remain exactly watertight.
fn stitch_quantized_edges(
    faces: &mut Vec<Facet>,
    seams: &BTreeMap<[WorldVertex; 2], BTreeSet<WorldVertex>>,
) {
    let pending = std::mem::take(faces);
    for first in pending {
        let mut fragments = vec![first];
        while let Some(face) = fragments.pop() {
            let [a, b, c] = face.triangle;
            let broken =
                [[a, b, c], [b, c, a], [c, a, b]]
                    .into_iter()
                    .find_map(|[lo, hi, other]| {
                        let interior = seams.get(&[lo.min(hi), lo.max(hi)])?;
                        Some((lo, interior, hi, other))
                    });
            if let Some((lo, knots, hi, other)) = broken {
                let mut between = knots.iter().copied().collect::<Vec<_>>();
                between.sort_unstable_by_key(|p| p[0].abs_diff(lo[0]) + p[2].abs_diff(lo[2]));
                let line = std::iter::once(lo)
                    .chain(between)
                    .chain(std::iter::once(hi))
                    .collect::<Vec<_>>();
                fragments.extend(line.windows(2).map(|edge| Facet {
                    material: face.material,
                    triangle: [edge[0], edge[1], other],
                }));
            } else {
                faces.push(face);
            }
        }
    }
}

fn require_sheet(source: &[&Facet], output: &Changes) -> io::Result<()> {
    let mut counts = BTreeMap::<[WorldVertex; 2], u8>::new();
    let boundary = |[a, b]: [WorldVertex; 2]| {
        [0, 2]
            .into_iter()
            .any(|axis| a[axis] == b[axis] && [0, CHUNK_MM as i32].contains(&a[axis]))
    };
    let triangles = output.values().flatten().map(|face| face.triangle);
    let mut area = 0;
    for triangle in triangles {
        let [a, b, c] = triangle;
        let signed = signed_area(triangle);
        if signed <= 0 {
            return Err(invalid("OSM 1420138489: нарушен порядок граней"));
        }
        area += signed;
        for [p, q] in [[a, b], [b, c], [c, a]] {
            let count = counts.entry([p.min(q), p.max(q)]).or_default();
            *count = count.saturating_add(1);
        }
    }
    let edges = source
        .iter()
        .flat_map(|face| {
            let [a, b, c] = face.triangle;
            [[a, b], [b, c], [c, a]].map(|[p, q]| [p.min(q), p.max(q)])
        })
        .filter(|&edge| boundary(edge))
        .collect::<BTreeSet<_>>();
    let wrong_edge = counts.iter().find(|&(&edge, &count)| {
        if boundary(edge) {
            !edges.contains(&edge) || count != 1
        } else {
            count != 2
        }
    });
    let missing_edge = edges.iter().find(|&edge| counts.get(edge) != Some(&1));
    let expected_area = 2 * CHUNK_MM * CHUNK_MM;
    if area != expected_area || wrong_edge.is_some() || missing_edge.is_some() {
        return Err(invalid(format!(
            "OSM 1420138489: неполная поверхность, площадь {area}/{expected_area}, стык {wrong_edge:?}, граница {missing_edge:?}"
        )));
    }
    Ok(())
}
