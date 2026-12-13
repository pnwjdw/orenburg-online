//! Triangulate exact OSM polygon bounds for upward-facing horizontal surfaces.

use crate::{areas::Polygon, projection::HorizontalPoint};
use spade::{
    CdtEdge, ConstrainedDelaunayTriangulation, Point2, Triangulation as _,
    handles::{DirectedEdgeHandle, FixedVertexHandle},
};

/// Index of an original contour in a polygon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RingId {
    /// Index into the polygon's outer ring.
    Outer,
    /// Index into the polygon's list of inner rings.
    Hole(usize),
}

/// A vertex from one of the supplied closed rings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceVertex {
    /// Ring that supplies the original position.
    pub ring: RingId,
    /// Index in that ring, excluding the duplicate closing position.
    pub index: usize,
}

impl SourceVertex {
    /// Look up the original position in the supplied polygon.
    pub fn position(self, polygon: &Polygon) -> Option<HorizontalPoint> {
        let ring = match self.ring {
            RingId::Outer => &polygon.outer,
            RingId::Hole(index) => polygon.holes.get(index)?,
        };
        ring.get(self.index).copied()
    }
}

/// Validated horizontal triangles covering the exact input domain.
#[derive(Debug, PartialEq)]
pub struct TriangulatedPolygon {
    /// Triangles with normals facing +Y in a right-handed X/Y/Z model.
    pub triangles: Vec<[SourceVertex; 3]>,
    /// Filled area in square metres, with the holes subtracted.
    pub area_m2: f64,
}

/// The original boundary rejected during triangulation.
#[derive(Debug, PartialEq, Eq)]
pub enum TriangulationError {
    /// The ring is missing an exact closing position.
    OpenRing(RingId),
    /// The ring has fewer than three original vertices.
    TooFewVertices(RingId),
    /// The numeric coordinate lies outside the triangulator's supported range.
    InvalidCoordinate(SourceVertex),
    /// Two source indices use the same position, including touching rings.
    RepeatedPosition([SourceVertex; 2]),
    /// The area or winding cannot be resolved safely with f64 arithmetic.
    DegenerateRing(RingId),
    /// A boundary segment intersects another constraint.
    IntersectingBoundary([SourceVertex; 2]),
    /// The original segment cannot be kept whole, including a vertex in its interior.
    SplitBoundary([SourceVertex; 2]),
    /// The surface is on the wrong side of a boundary, such as an outside or nested hole.
    WrongBoundarySide([SourceVertex; 2]),
    /// The constraint graph is not a complete closed surface.
    InvalidDomain,
    /// The emitted triangles do not conserve the expected positive filled area.
    AreaMismatch,
}

type Mesh = ConstrainedDelaunayTriangulation<Point2<f64>>;
type Edge<'a> = DirectedEdgeHandle<'a, Point2<f64>, (), CdtEdge<()>, ()>;

/// Triangulate a closed outer ring and all its closed holes without moving or adding vertices.
///
/// The returned order is deterministic. Errors return no partial mesh.
pub fn triangulate(polygon: &Polygon) -> Result<TriangulatedPolygon, TriangulationError> {
    let boundary = Boundary::new(polygon)?;
    let mut conflict = None;
    let mesh = Mesh::try_bulk_load_cdt(boundary.points, boundary.edges.clone(), |edge| {
        conflict.get_or_insert(edge);
    })
    .map_err(|_| TriangulationError::InvalidDomain)?;
    let sources = boundary.sources;
    let source = |vertex: usize| sources[vertex];
    if let Some(edge) = conflict {
        return Err(TriangulationError::IntersectingBoundary(edge.map(source)));
    }
    if mesh.num_vertices() != sources.len() {
        return Err(TriangulationError::InvalidDomain);
    }

    let mut exact_edges = Vec::with_capacity(boundary.edges.len());
    for edge in boundary.edges {
        let [start, end] = edge.map(FixedVertexHandle::from_index);
        let cdt_edge = mesh
            .get_edge_from_neighbors(start, end)
            .filter(|edge| edge.is_constraint_edge())
            .ok_or_else(|| TriangulationError::SplitBoundary(edge.map(source)))?;
        exact_edges.push(cdt_edge);
    }
    if mesh.num_constraints() != exact_edges.len() {
        return Err(TriangulationError::InvalidDomain);
    }

    let inside = fill_faces(&mesh)?;
    for &edge in &exact_edges {
        if !inside[edge.face().index()] || inside[edge.rev().face().index()] {
            let vertices = edge.vertices().map(|vertex| vertex.index());
            return Err(TriangulationError::WrongBoundarySide(vertices.map(source)));
        }
    }

    let mut triangles = Vec::new();
    let mut mesh_area = AreaSum::default();
    for face in mesh.inner_faces().filter(|face| inside[face.index()]) {
        let vertices = face.vertices();
        let [a, b, c] = vertices.map(|vertex| vertex.position());
        let (area, magnitude) = determinant(a, b, c);
        if !area.is_finite() || area <= 0.0 {
            return Err(TriangulationError::AreaMismatch);
        }
        mesh_area.add(area, magnitude);
        // Positive winding in X/Z points toward -Y. Reverse for the roof or water surface.
        let mut triangle = vertices.map(|vertex| vertex.index());
        triangle.swap(1, 2);
        let [a, b, c] = triangle;
        triangle = if b < a && b < c {
            [b, c, a]
        } else if c < a {
            [c, a, b]
        } else {
            triangle
        };
        triangles.push(triangle);
    }
    let expected_count = sources.len() + 2 * polygon.holes.len() - 2;
    let expected = boundary.area.total();
    let actual = mesh_area.total();
    if triangles.len() != expected_count
        || (expected - actual).abs() > boundary.area.roundoff() + mesh_area.roundoff()
    {
        return Err(TriangulationError::AreaMismatch);
    }
    triangles.sort_unstable();
    Ok(TriangulatedPolygon {
        triangles: triangles
            .into_iter()
            .map(|triangle| triangle.map(source))
            .collect(),
        area_m2: actual * 0.5,
    })
}

fn fill_faces<'a>(mesh: &'a Mesh) -> Result<Vec<bool>, TriangulationError> {
    let mut inside = vec![None; mesh.num_all_faces()];
    let mut pending = vec![(mesh.outer_face(), false)];
    while let Some((face, filled)) = pending.pop() {
        let entry = &mut inside[face.index()];
        if let Some(previous) = entry {
            if *previous != filled {
                return Err(TriangulationError::InvalidDomain);
            }
            continue;
        }
        *entry = Some(filled);
        // A contour toggles parity. Other edges lie within the same connected region.
        let across = |edge: Edge<'a>| (edge.rev().face(), filled ^ edge.is_constraint_edge());
        if let Some(inner) = face.as_inner() {
            pending.extend(inner.adjacent_edges().map(across));
        } else {
            pending.extend(mesh.convex_hull().map(across));
        }
    }
    inside
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(TriangulationError::InvalidDomain)
}

struct Boundary {
    points: Vec<Point2<f64>>,
    sources: Vec<SourceVertex>,
    edges: Vec<[usize; 2]>,
    area: AreaSum,
}

impl Boundary {
    fn new(polygon: &Polygon) -> Result<Self, TriangulationError> {
        let mut boundary = Self {
            points: Vec::new(),
            sources: Vec::new(),
            edges: Vec::new(),
            area: AreaSum::default(),
        };
        boundary.add_ring(RingId::Outer, &polygon.outer)?;
        for (index, hole) in polygon.holes.iter().enumerate() {
            boundary.add_ring(RingId::Hole(index), hole)?;
        }
        if boundary.area.total() <= boundary.area.roundoff() {
            return Err(TriangulationError::AreaMismatch);
        }
        boundary.sort_input()
    }

    fn add_ring(
        &mut self,
        ring: RingId,
        closed: &[HorizontalPoint],
    ) -> Result<(), TriangulationError> {
        if closed.len() < 4 {
            return Err(TriangulationError::TooFewVertices(ring));
        }
        let start = self.points.len();
        let count = closed.len() - 1;
        for (index, &point) in closed.iter().enumerate() {
            let source = SourceVertex { ring, index };
            let point = Point2::new(point.x_m, point.z_m);
            spade::validate_vertex(&point)
                .map_err(|_| TriangulationError::InvalidCoordinate(source))?;
            if index < count {
                self.points.push(point);
                self.sources.push(source);
            }
        }
        if closed.first() != closed.last() {
            return Err(TriangulationError::OpenRing(ring));
        }

        let points = &self.points[start..];
        let mut area = AreaSum::default();
        for pair in points[1..].windows(2) {
            let (term, magnitude) = determinant(points[0], pair[0], pair[1]);
            area.add(term, magnitude);
        }
        if area.total().abs() <= area.roundoff() {
            return Err(TriangulationError::DegenerateRing(ring));
        }
        let outer = ring == RingId::Outer;
        let signed_area = if outer {
            area.total().abs()
        } else {
            -area.total().abs()
        };
        self.area.add(signed_area, area.magnitude);
        let forward = (area.total() > 0.0) == outer;
        for index in 0..count {
            let mut edge = [start + index, start + (index + 1) % count];
            if !forward {
                edge.swap(0, 1);
            }
            self.edges.push(edge);
        }
        Ok(())
    }

    fn sort_input(mut self) -> Result<Self, TriangulationError> {
        // Canonical geometry order also fixes tie choices for cocircular points.
        let mut order = (0..self.points.len()).collect::<Vec<_>>();
        let coordinate = |value: f64| if value == 0.0 { 0.0 } else { value };
        order.sort_unstable_by(|&a, &b| {
            let [a, b] = [self.points[a], self.points[b]];
            coordinate(a.x)
                .total_cmp(&coordinate(b.x))
                .then_with(|| coordinate(a.y).total_cmp(&coordinate(b.y)))
        });
        for pair in order.windows(2) {
            if self.points[pair[0]] == self.points[pair[1]] {
                let mut sources = [self.sources[pair[0]], self.sources[pair[1]]];
                sources.sort_unstable();
                return Err(TriangulationError::RepeatedPosition(sources));
            }
        }
        let mut positions = vec![0; order.len()];
        for (new, &old) in order.iter().enumerate() {
            positions[old] = new;
        }
        for edge in &mut self.edges {
            *edge = edge.map(|index| positions[index]);
        }
        self.edges
            .sort_unstable_by_key(|&[a, b]| [a.min(b), a.max(b)]);
        self.points = order.iter().map(|&index| self.points[index]).collect();
        self.sources = order.iter().map(|&index| self.sources[index]).collect();
        Ok(self)
    }
}

#[derive(Default)]
struct AreaSum {
    sum: f64,
    correction: f64,
    magnitude: f64,
}

impl AreaSum {
    fn add(&mut self, value: f64, magnitude: f64) {
        let next = self.sum + value;
        // Neumaier compensated sum, including cancellation in concave rings.
        self.correction += if self.sum.abs() >= value.abs() {
            (self.sum - next) + value
        } else {
            (value - next) + self.sum
        };
        self.sum = next;
        self.magnitude += magnitude;
    }

    fn total(&self) -> f64 {
        self.sum + self.correction
    }

    fn roundoff(&self) -> f64 {
        // Bound based on the products being subtracted, without a metre-based tolerance.
        32.0 * f64::EPSILON * self.magnitude + f64::MIN_POSITIVE
    }
}

fn determinant(a: Point2<f64>, b: Point2<f64>, c: Point2<f64>) -> (f64, f64) {
    let left = (b.x - a.x) * (c.y - a.y);
    let right = (b.y - a.y) * (c.x - a.x);
    (left - right, left.abs() + right.abs())
}
