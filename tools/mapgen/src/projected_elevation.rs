//! One smoothed elevation lattice shared by rendering, roads and collision.

use crate::{
    projection::{HorizontalPoint, OrenburgProjection},
    terrain::fallback_height,
};
use std::io;

const STEP_M: f64 = 32.0;
const MAX_CELLS: usize = 2_000_000;

#[derive(Clone, Copy, Default)]
struct Cell {
    sum: f64,
    coverage: f64,
}

/// Statically sampled elevation in the same metres as the island geometry.
pub struct ProjectedElevation {
    first: [i32; 2],
    size: [usize; 2],
    reference_m: f64,
    cells: Vec<Cell>,
}

impl ProjectedElevation {
    /// Resample the geographical source once before preparing individual chunks.
    ///
    /// Bounds are [minimum, maximum] in local metres. Reference height is the
    /// measured relative datum of the urban river, before laying water at Y=0.
    pub fn build(
        bounds: [HorizontalPoint; 2],
        reference_m: f64,
        mut sample_geographic: impl FnMut(f64, f64) -> Option<f64>,
    ) -> io::Result<Self> {
        let low = [bounds[0].x_m, bounds[0].z_m];
        let high = [bounds[1].x_m, bounds[1].z_m];
        if !(-12_000.0..=10_000.0).contains(&reference_m)
            || ![0, 1].into_iter().all(|axis| {
                (-90_000.0..=90_000.0).contains(&low[axis])
                    && (-90_000.0..=90_000.0).contains(&high[axis])
                    && low[axis] < high[axis]
            })
        {
            return Err(invalid("Недопустимые границы высот"));
        }
        let first = low.map(|metres| (metres / STEP_M).floor() as i32 - 2);
        let limit = high.map(|metres| (metres / STEP_M).ceil() as i32 + 2);
        let size = [0, 1].map(|axis| (limit[axis] - first[axis] + 1) as usize);
        let count = size[0]
            .checked_mul(size[1])
            .filter(|count| *count <= MAX_CELLS)
            .ok_or_else(|| invalid("Слишком много точек высот"))?;
        let projection = OrenburgProjection::default();
        let mut raw = Vec::with_capacity(count);
        for z in first[1]..=limit[1] {
            for x in first[0]..=limit[0] {
                let point = HorizontalPoint {
                    x_m: f64::from(x) * STEP_M,
                    z_m: f64::from(z) * STEP_M,
                };
                let [latitude, longitude] = projection
                    .unproject_local(point)
                    .ok_or_else(|| invalid("Координата вне исходной сетки высот"))?;
                let value = sample_geographic(latitude, longitude)
                    .filter(|metres| (-12_000.0..=10_000.0).contains(metres));
                raw.push(value.map_or(Cell::default(), |sum| Cell { sum, coverage: 1.0 }));
            }
        }
        let mut cells = raw.clone();
        for z in 1..size[1] - 1 {
            for x in 1..size[0] - 1 {
                let mut combined = Cell::default();
                for (row, row_weight) in [1.0, 2.0, 1.0].into_iter().enumerate() {
                    for (column, column_weight) in [1.0, 2.0, 1.0].into_iter().enumerate() {
                        let weight = row_weight * column_weight / 16.0;
                        let source = raw[(z + row - 1) * size[0] + x + column - 1];
                        combined.sum += source.sum * weight;
                        combined.coverage += source.coverage * weight;
                    }
                }
                cells[z * size[0] + x] = combined;
            }
        }
        Ok(Self {
            first,
            size,
            reference_m,
            cells,
        })
    }

    /// Blended land elevation with the same continuous shoreline and water as before.
    pub fn height(&self, point: HorizontalPoint, signed_shore_m: f64) -> Option<f64> {
        let fallback = fallback_height(point, signed_shore_m)?;
        if signed_shore_m <= 0.0 {
            return Some(fallback);
        }
        let Some(cell) = self.sample(point).filter(|cell| cell.coverage > 0.0) else {
            return Some(fallback);
        };
        let relative = (cell.sum / cell.coverage - self.reference_m).max(0.08);
        let transition_m = (relative / 0.23).max(110.0);
        let t = (signed_shore_m / transition_m).clamp(0.0, 1.0);
        let settled = relative * t * t * (3.0 - 2.0 * t);
        Some(fallback + (settled - fallback) * cell.coverage)
    }

    fn sample(&self, point: HorizontalPoint) -> Option<Cell> {
        let x = point.x_m / STEP_M - f64::from(self.first[0]);
        let z = point.z_m / STEP_M - f64::from(self.first[1]);
        if !(1.0..(self.size[0] - 2) as f64).contains(&x)
            || !(1.0..(self.size[1] - 2) as f64).contains(&z)
        {
            return None;
        }
        let column = x.floor() as usize;
        let row = z.floor() as usize;
        let mut result = Cell::default();
        for (dy, weight_y) in [1.0 - z.fract(), z.fract()].into_iter().enumerate() {
            for (dx, weight_x) in [1.0 - x.fract(), x.fract()].into_iter().enumerate() {
                let cell = self.cells[(row + dy) * self.size[0] + column + dx];
                let weight = weight_x * weight_y;
                result.sum += cell.sum * weight;
                result.coverage += cell.coverage * weight;
            }
        }
        Some(result)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
