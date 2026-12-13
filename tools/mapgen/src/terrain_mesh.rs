//! Terrain tile meshes keep exactly the same edge vertices at all three LODs.

use crate::{
    chunks::{CHUNK_MM, ChunkId},
    projection::HorizontalPoint,
    tile_mesh::WorldVertex,
};
use std::io;

const CELLS: usize = 16;
const CELL_MM: i64 = CHUNK_MM / CELLS as i64;

/// Triangles in global millimetres for the near, medium and far render levels.
pub type TerrainLevels = [Vec<[WorldVertex; 3]>; 3];

/// Mesh one tile on the global 16 m grid. Coarser cells retain all samples on
/// the outer edge and fan across them, so a near tile can border a far tile.
pub fn mesh(
    tile: ChunkId,
    mut sample: impl FnMut(HorizontalPoint) -> Option<f64>,
) -> io::Result<TerrainLevels> {
    let mut points = [[[0; 3]; CELLS + 1]; CELLS + 1];
    for (z, row) in points.iter_mut().enumerate() {
        for (x, vertex) in row.iter_mut().enumerate() {
            let x = i32::try_from(i64::from(tile.x) * CHUNK_MM + CELL_MM * x as i64)
                .map_err(|_| invalid("Переполнена координата рельефа X"))?;
            let z = i32::try_from(i64::from(tile.z) * CHUNK_MM + CELL_MM * z as i64)
                .map_err(|_| invalid("Переполнена координата рельефа Z"))?;
            let point = HorizontalPoint {
                x_m: f64::from(x) * 0.001,
                z_m: f64::from(z) * 0.001,
            };
            let y = sample(point)
                .and_then(crate::meshes::elevation)
                .ok_or_else(|| invalid("Нет высоты в точке рельефа"))?;
            *vertex = [x, y, z];
        }
    }
    Ok([1, 2, 4].map(|step| level(&points, step)))
}

fn level(grid: &[[WorldVertex; CELLS + 1]; CELLS + 1], step: usize) -> Vec<[WorldVertex; 3]> {
    let mut triangles = Vec::with_capacity(2 * (CELLS / step).pow(2));
    for z in (0..CELLS).step_by(step) {
        for x in (0..CELLS).step_by(step) {
            let right = x + step;
            let bottom = z + step;
            let quad = [
                grid[z][x],
                grid[bottom][x],
                grid[bottom][right],
                grid[z][right],
            ];
            let intermediate = step > 1 && (x == 0 || z == 0 || right == CELLS || bottom == CELLS);
            if !intermediate {
                let [a, b, c, d] = quad;
                triangles.extend([[a, b, c], [a, c, d]]);
                continue;
            }
            let center = grid[z + step / 2][x + step / 2];
            let mut rim = Vec::with_capacity(step * 4);
            rim.push(quad[0]);
            if x == 0 {
                rim.extend(grid[z + 1..bottom].iter().map(|row| row[x]));
            }
            rim.push(quad[1]);
            if bottom == CELLS {
                rim.extend(grid[bottom][x + 1..right].iter().copied());
            }
            rim.push(quad[2]);
            if right == CELLS {
                rim.extend(grid[z + 1..bottom].iter().rev().map(|row| row[right]));
            }
            rim.push(quad[3]);
            if z == 0 {
                rim.extend(grid[z][x + 1..right].iter().rev().copied());
            }
            rim.push(quad[0]);
            triangles.extend(rim.windows(2).map(|edge| [center, edge[0], edge[1]]));
        }
    }
    triangles
}

/// Zero-height water surface on the submerged portion of a terrain triangle.
/// Crossings use the same canonical endpoint order on both sides of every edge.
pub fn water([a, b, c]: [WorldVertex; 3]) -> Vec<[WorldVertex; 3]> {
    if [a, b, c].iter().all(|point| point[1] >= 0) {
        return Vec::new();
    }
    let mut polygon = Vec::with_capacity(4);
    for (from, to) in [(a, b), (b, c), (c, a)] {
        if from[1] <= 0 {
            polygon.push([from[0], 0, from[2]]);
        }
        if (from[1] < 0 && to[1] > 0) || (from[1] > 0 && to[1] < 0) {
            let [low, high] = if from[1] < 0 { [from, to] } else { [to, from] };
            let ratio = -f64::from(low[1]) / (f64::from(high[1]) - f64::from(low[1]));
            let position = |axis: usize| {
                let start = f64::from(low[axis]);
                ((f64::from(high[axis]) - start) * ratio + start).round() as i32
            };
            polygon.push([position(0), 0, position(2)]);
        }
    }
    polygon
        .get(1..)
        .into_iter()
        .flat_map(|tail| tail.windows(2))
        .map(|edge| [polygon[0], edge[0], edge[1]])
        .filter(|&[a, b, c]| {
            let d = |from, to| i128::from(to) - i128::from(from);
            d(a[2], b[2]) * d(a[0], c[0]) > d(a[0], b[0]) * d(a[2], c[2])
        })
        .collect()
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
