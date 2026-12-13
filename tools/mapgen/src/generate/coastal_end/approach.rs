//! Cut a shallow, dry corridor into the independently sampled terrain LODs.
use super::{LinearProfile, distance_before_end};
use crate::{
    chunks::{CHUNK_MM, ChunkId},
    projection::HorizontalPoint,
    terrain_mesh::TerrainLevels,
    tile_mesh::WorldVertex,
};
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation as _};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub(in crate::generate) const TILE: ChunkId = ChunkId { x: 22, z: -33 };
const END_LIMITS: [f64; 4] = [-58.0, -53.0, -8.0, -5.0];
const LATERAL_KNOTS: [f64; 5] = [-5.0, -3.52, 0.0, 3.52, 5.0];
const SUBGRADE_CLEARANCE_M: f64 = 0.04;
const MIN_DRY_Y_M: f64 = 0.005;
type Face = [WorldVertex; 3];
type Mesh = ConstrainedDelaunayTriangulation<Point2<f64>>;

pub(in crate::generate) struct Approach {
    end: HorizontalPoint,
    forward: [f64; 2],
    sections: Vec<(f64, f64)>,
}

impl Approach {
    pub(in crate::generate) fn new(
        run: &[HorizontalPoint],
        profile: &LinearProfile,
        is_dry: impl Fn(HorizontalPoint) -> bool,
    ) -> Option<Self> {
        let &[.., previous, end] = run else {
            return None;
        };
        let dx = end.x_m - previous.x_m;
        let dz = end.z_m - previous.z_m;
        let length = dx.hypot(dz);
        if length <= -END_LIMITS[0] {
            return None;
        }
        let end_station = profile.0.last()?.distance;
        let bounds = END_LIMITS[0]..=END_LIMITS[3];
        let mut knots = END_LIMITS.to_vec();
        knots.extend(profile.0.iter().filter_map(|section| {
            let s = section.distance - end_station;
            bounds.contains(&s).then_some(s)
        }));
        knots.sort_unstable_by(f64::total_cmp);
        knots.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let sections = knots
            .into_iter()
            .map(|s| Some((s, distance_before_end(profile, -s)?.base)))
            .collect::<Option<Vec<_>>>()?;
        let approach = Self {
            end,
            forward: [dx / length, dz / length],
            sections,
        };
        let [low_x, low_z] = TILE.origin_mm().map(|origin| origin as f64 * 0.001);
        let size = CHUNK_MM as f64 * 0.001;
        for s in END_LIMITS {
            for u in LATERAL_KNOTS {
                let point = approach.world(s, u);
                if !(low_x + 1.0..low_x + size - 1.0).contains(&point.x)
                    || !(low_z + 1.0..low_z + size - 1.0).contains(&point.y)
                    || !is_dry(HorizontalPoint {
                        x_m: point.x,
                        z_m: point.y,
                    })
                {
                    return None;
                }
            }
        }
        Some(approach)
    }

    fn world(&self, s: f64, u: f64) -> Point2<f64> {
        let [x, z] = self.forward;
        Point2::new(self.end.x_m + s * x - u * z, self.end.z_m + s * z + u * x)
    }

    fn local(&self, point: Point2<f64>) -> [f64; 2] {
        let [x, z] = self.forward;
        let dx = point.x - self.end.x_m;
        let dz = point.y - self.end.z_m;
        [dx * x + dz * z, -dx * z + dz * x]
    }

    fn floor(&self, point: Point2<f64>, source_y: f64) -> Option<f64> {
        let [s, u] = self.local(point);
        let [outer_in, inner_in, inner_out, outer_out] = END_LIMITS;
        let lateral = u.abs();
        const TOLERANCE_M: f64 = 1e-8;
        let in_patch = (outer_in - TOLERANCE_M..=outer_out + TOLERANCE_M).contains(&s)
            && lateral <= LATERAL_KNOTS[4] + TOLERANCE_M;
        if in_patch && source_y <= MIN_DRY_Y_M {
            return None;
        }
        if s <= outer_in + 1e-8 || s >= outer_out - 1e-8 || lateral >= LATERAL_KNOTS[4] - 1e-8 {
            return Some(source_y);
        }
        let &[(before, low), (after, high)] = self
            .sections
            .array_windows()
            .find(|[(a, _), (b, _)]| *a <= s && s <= *b)?;
        let road = (high - low).mul_add((s - before) / (after - before), low);
        let end_weight = ((s - outer_in) / (inner_in - outer_in))
            .min((outer_out - s) / (outer_out - inner_out))
            .min(1.0);
        let side_weight =
            ((LATERAL_KNOTS[4] - lateral) / (LATERAL_KNOTS[4] - LATERAL_KNOTS[3])).min(1.0);
        let ceiling = (road - SUBGRADE_CLEARANCE_M).max(MIN_DRY_Y_M);
        Some((source_y.min(ceiling) - source_y).mul_add(end_weight * side_weight, source_y))
    }

    pub(in crate::generate) fn terrain(
        &self,
        source: &TerrainLevels,
    ) -> io::Result<Option<TerrainLevels>> {
        let mut levels = TerrainLevels::default();
        for (out, original) in levels.iter_mut().zip(source) {
            let Some(faces) = self.level(original)? else {
                return Ok(None);
            };
            *out = faces;
        }
        Ok(Some(levels))
    }

    fn level(&self, source: &[Face]) -> io::Result<Option<Vec<Face>>> {
        let mut vertices = Vec::new();
        let mut indices = BTreeMap::new();
        let mut edges = BTreeSet::new();
        for face in source {
            let endpoints = face.map(|[x, y, z]| {
                *indices.entry([x, z]).or_insert_with(|| {
                    let index = vertices.len();
                    vertices.push([x, y, z]);
                    index
                })
            });
            for (a, b) in endpoints
                .into_iter()
                .zip(endpoints.into_iter().cycle().skip(1))
            {
                edges.insert([a.min(b), a.max(b)]);
            }
        }
        let points = vertices.iter().copied().map(horizontal).collect();
        let mut mesh = Mesh::try_bulk_load_cdt(points, edges.iter().copied().collect(), |_| {})
            .map_err(|error| invalid(format!("terrain constraint: {error:?}")))?;
        if mesh.num_constraints() != edges.len() || mesh.num_vertices() != vertices.len() {
            return Err(invalid("incomplete source terrain constraints"));
        }

        let mut rows = Vec::with_capacity(self.sections.len());
        for &(s, _) in &self.sections {
            let mut row = Vec::with_capacity(LATERAL_KNOTS.len());
            for u in LATERAL_KNOTS {
                row.push(
                    mesh.insert(self.world(s, u))
                        .map_err(|error| invalid(format!("terrain station: {error:?}")))?,
                );
            }
            rows.push(row);
        }
        for row in &rows {
            for edge in row.windows(2) {
                mesh.add_constraint_and_split(edge[0], edge[1], |point| point);
            }
        }
        for pair in rows.windows(2) {
            for (&a, &b) in pair[0].iter().zip(&pair[1]) {
                mesh.add_constraint_and_split(a, b, |point| point);
            }
        }

        // Both sides of every internal seam use this same quantized vertex.
        let mut points = Vec::with_capacity(mesh.num_vertices());
        for vertex in mesh.vertices() {
            let p = vertex.position();
            let x = (p.x * 1000.0).round() as i32;
            let z = (p.y * 1000.0).round() as i32;
            let Some(y) = source_y(source, p).and_then(|y| self.floor(p, y)) else {
                return Ok(None);
            };
            points.push([x, (y * 1000.0).round() as i32, z]);
        }
        let mut shared = BTreeMap::new();
        for &[x, y, z] in &points {
            let lowest = shared.entry([x, z]).or_insert(y);
            *lowest = (*lowest).min(y);
        }
        let mut faces = Vec::new();
        for face in mesh.inner_faces() {
            let mut triangle = face.vertices().map(|vertex| {
                let [x, _, z] = points[vertex.index()];
                [x, shared[&[x, z]], z]
            });
            triangle.swap(1, 2);
            if area(triangle) != 0 {
                faces.push(triangle);
            }
        }
        if !same_sheet(source, &faces) {
            return Err(invalid("coastal terrain lost exact tile coverage"));
        }
        Ok(Some(faces))
    }
}

fn horizontal([x, _, z]: WorldVertex) -> Point2<f64> {
    Point2::new(f64::from(x) * 0.001, f64::from(z) * 0.001)
}

fn source_y(source: &[Face], point: Point2<f64>) -> Option<f64> {
    let delta = |a: Point2<f64>, b: Point2<f64>| [a.x - b.x, a.y - b.y];
    let determinant = |[x, z]: [f64; 2], [u, v]: [f64; 2]| x * v - z * u;
    source.iter().find_map(|&face| {
        let [a, b, c] = face.map(horizontal);
        let [b, c, point] = [b, c, point].map(|p| delta(p, a));
        let denom = determinant(b, c);
        let u = determinant(point, c) / denom;
        let v = determinant(b, point) / denom;
        (u >= -1e-8 && v >= -1e-8 && u + v <= 1.0 + 1e-8).then(|| {
            let [a, b, c] = face.map(|p| f64::from(p[1]) * 0.001);
            (b - a).mul_add(u, (c - a).mul_add(v, a))
        })
    })
}

fn area([a, b, c]: Face) -> i64 {
    i64::from(b[2] - a[2]) * i64::from(c[0] - a[0])
        - i64::from(b[0] - a[0]) * i64::from(c[2] - a[2])
}

fn same_sheet(source: &[Face], faces: &[Face]) -> bool {
    let [x, z] = TILE.origin_mm().map(|axis| axis as i32);
    let far_x = x + CHUNK_MM as i32;
    let far_z = z + CHUNK_MM as i32;
    let boundary = |a: WorldVertex, b: WorldVertex| {
        let same = |axis: usize, value: i32| a[axis] == value && b[axis] == value;
        same(0, x) || same(0, far_x) || same(2, z) || same(2, far_z)
    };
    let segments = |triangles: &[Face]| {
        let mut counts = BTreeMap::<_, u8>::new();
        for &[a, b, c] in triangles {
            for [p, q] in [[a, b], [b, c], [c, a]] {
                let count = counts.entry([p.min(q), p.max(q)]).or_default();
                *count = count.saturating_add(1);
            }
        }
        counts
    };
    let expected = segments(source);
    let new = segments(faces);
    faces.iter().all(|&face| area(face) > 0)
        && faces.iter().copied().map(area).sum::<i64>() == 2 * CHUNK_MM * CHUNK_MM
        && new.iter().all(|(&[a, b], &count)| {
            if boundary(a, b) {
                count == 1 && expected.get(&[a, b]) == Some(&1)
            } else {
                count == 2
            }
        })
        && expected.iter().all(|(&[a, b], &count)| {
            !boundary(a, b) || (count == 1 && new.get(&[a, b]) == Some(&1))
        })
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
