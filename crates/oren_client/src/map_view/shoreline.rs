//! North-up inset water, built on the existing mesh worker. Merge intersecting
//! triangle spans before drawing so antialiasing cannot reveal internal edges.
use super::{ChunkId, Level, MapMaterial, Tile, geometry};
use std::collections::BTreeMap;

// Half-metre samples are finer than an ordinary pixel of the 280 m inset.
// The signed tile origin is applied only once, after local-mm rasterization.
const STEP_MM: i32 = 500;
const SIDE_MM: i32 = 256_000;
const ROWS: usize = (SIDE_MM / STEP_MM) as usize;

#[derive(Debug, PartialEq, Eq)]
struct Band {
    x: [i32; 2],
    z: [i32; 2],
}

#[derive(Default)]
pub(super) struct Water(Vec<Band>);

pub(super) fn prepare(tile: &Tile, level: Level) -> Water {
    if level != Level::Near {
        return Water::default();
    }
    let mut rows = Vec::new();
    for face in &tile.lods[geometry::lod_index(Level::Near)] {
        if face.material == MapMaterial::Water as u16 {
            if rows.is_empty() {
                rows.resize_with(ROWS, Vec::new);
            }
            scan(face.triangle.map(|[x, _, z]| [x, z]), &mut rows);
        }
    }
    let mut bands = Water::default();
    for (row, mut segments) in rows.into_iter().enumerate() {
        let z = row as i32 * STEP_MM;
        segments.sort_unstable();
        let mut segments = segments.into_iter().peekable();
        while let Some([start, mut end]) = segments.next() {
            while let Some([_, next]) = segments.next_if(|next| next[0] <= end) {
                end = end.max(next);
            }
            if let Some(last) = bands.0.last_mut()
                && last.x == [start, end]
                && last.z[1] == z
            {
                last.z[1] += STEP_MM;
            } else {
                bands.0.push(Band {
                    x: [start, end],
                    z: [z, z + STEP_MM],
                });
            }
        }
    }
    bands
}

fn scan(mut corners: [[i32; 2]; 3], rows: &mut [Vec<[i32; 2]>]) {
    corners.sort_unstable_by_key(|point| point[1]);
    let [a, b, c] = corners;
    let row = |z: i32| ((z.clamp(0, SIDE_MM) + STEP_MM / 2 - 1) / STEP_MM) as usize;
    for (index, spans) in rows.iter_mut().enumerate().take(row(c[1])).skip(row(a[1])) {
        let z = index as i32 * STEP_MM + STEP_MM / 2;
        // Half-open edges include a vertex only on its lower-Z side.
        // Horizontal edges are never used as divisors.
        let cross = |[x0, z0]: [i32; 2], [x1, z1]: [i32; 2]| {
            let t = (f64::from(z) - f64::from(z0)) / (f64::from(z1) - f64::from(z0));
            let x = f64::from(x0) + t * (f64::from(x1) - f64::from(x0));
            (x.round() as i32).clamp(0, SIDE_MM)
        };
        let first = cross(a, c);
        let second = if z < b[1] { cross(a, b) } else { cross(b, c) };
        if first != second {
            spans.push([first.min(second), first.max(second)]);
        }
    }
}

/// Only currently published near tiles with non-empty coverage are retained.
#[derive(Default)]
pub(crate) struct Layer(BTreeMap<ChunkId, Water>);

impl Layer {
    pub(super) fn publish(&mut self, id: ChunkId, water: Water) {
        if water.0.is_empty() {
            self.retire(id);
        } else {
            self.0.insert(id, water);
        }
    }

    pub(super) fn retire(&mut self, id: ChunkId) {
        self.0.remove(&id);
    }

    pub(crate) fn visible(
        &self,
        [min, max]: [[f64; 2]; 2],
        mut paint: impl FnMut([f64; 2], [f64; 2]),
    ) {
        for (id, water) in &self.0 {
            let origin = id.origin_mm().map(|mm| mm as f64 * 0.001);
            if (0..2).any(|axis| {
                origin[axis] >= max[axis] || origin[axis] + f64::from(SIDE_MM) * 0.001 <= min[axis]
            }) {
                continue;
            }
            for band in &water.0 {
                let [left, right] = band.x.map(|x| origin[0] + f64::from(x) * 0.001);
                let [top, bottom] = band.z.map(|z| origin[1] + f64::from(z) * 0.001);
                let start = [left.max(min[0]), top.max(min[1])];
                let end = [right.min(max[0]), bottom.min(max[1])];
                if start[0] < end[0] && start[1] < end[1] {
                    paint(start, end);
                }
            }
        }
    }
}
