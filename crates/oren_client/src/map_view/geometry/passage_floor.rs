//! Partition an existing terrain face between its two finishes on the original plane.

use oren_mapgen::tile_mesh::WorldVertex;

pub(super) type RenderFace = [[f64; 3]; 3];
type Point = [f64; 3];
type Edge = [[f64; 2]; 2];

pub(super) struct Floor {
    edges: [Edge; 4],
    low: [i32; 2],
    high: [i32; 2],
}

pub(super) struct Split {
    pub(super) ground: Vec<RenderFace>,
    pub(super) asphalt: Vec<RenderFace>,
}

impl Floor {
    pub(super) fn new(corners: [[i32; 2]; 4]) -> Self {
        let [a, b, c, d] = corners.map(|point| point.map(f64::from));
        let from_corners = |axis: usize| corners.map(|p| p[axis]);
        let sorted = |axis| {
            let mut values = from_corners(axis);
            values.sort_unstable();
            values
        };
        Self {
            edges: [[a, b], [b, c], [c, d], [d, a]],
            low: [sorted(0)[0], sorted(1)[0]],
            high: [sorted(0)[3], sorted(1)[3]],
        }
    }

    pub(super) fn partition(&self, triangle: [WorldVertex; 3]) -> Option<Split> {
        if [0, 2].into_iter().enumerate().any(|(axis, component)| {
            triangle.iter().all(|p| p[component] <= self.low[axis])
                || triangle.iter().all(|p| p[component] >= self.high[axis])
        }) {
            return None;
        }

        let mut inside = triangle.map(|v| v.map(f64::from)).to_vec();
        let mut outside = Vec::new();
        // Retire each outside part once. The remaining convex polygon is the
        // asphalt. No two emitted interiors overlap, and both sides use each
        // computed crossing with its interpolated original height.
        for edge in self.edges {
            let (next, other) = bisect(&inside, edge);
            if next.len() < 3 {
                return None;
            }
            outside.extend(fan(&other));
            inside = next;
        }
        let asphalt: Vec<_> = fan(&inside).collect();
        (!asphalt.is_empty()).then_some(Split {
            ground: outside,
            asphalt,
        })
    }
}

fn signed([[ax, az], [bx, bz]]: Edge, [x, _, z]: Point) -> f64 {
    (bx - ax).mul_add(z - az, -(bz - az) * (x - ax))
}

fn bisect(polygon: &[Point], edge: Edge) -> (Vec<Point>, Vec<Point>) {
    let mut kept = Vec::with_capacity(polygon.len() + 1);
    let mut other = Vec::with_capacity(polygon.len() + 1);
    for (&p, &q) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        let dp = signed(edge, p);
        let dq = signed(edge, q);
        if dp >= 0.0 {
            kept.push(p);
        }
        if dp <= 0.0 {
            other.push(p);
        }
        if (dp < 0.0 && dq > 0.0) || (dp > 0.0 && dq < 0.0) {
            // An edge shared by adjacent ground facets computes the identical
            // crossing even though the two facets traverse it oppositely.
            let (a, b, da, db) = if p <= q {
                (p, q, dp, dq)
            } else {
                (q, p, dq, dp)
            };
            let t = da / (da - db);
            let point = std::array::from_fn(|axis| (b[axis] - a[axis]).mul_add(t, a[axis]));
            kept.push(point);
            other.push(point);
        }
    }
    (kept, other)
}

fn fan(polygon: &[Point]) -> impl Iterator<Item = RenderFace> + '_ {
    polygon
        .get(1..)
        .into_iter()
        .flat_map(|tail| tail.windows(2))
        .filter_map(move |edge| {
            let triangle = [polygon[0], edge[0], edge[1]];
            (twice_area(triangle).abs() > 1e-7).then_some(triangle)
        })
}

fn twice_area([a, b, c]: RenderFace) -> f64 {
    signed([[a[0], a[2]], [b[0], b[2]]], c)
}
