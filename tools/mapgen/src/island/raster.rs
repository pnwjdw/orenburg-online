//! Fixed square grid and exact integer-lattice Euclidean buffers.

use super::invalid;
use crate::projection::HorizontalPoint;
use std::{io, ops::RangeInclusive};

pub(super) const STEP_M: i32 = 8;
const STEP: f64 = STEP_M as f64;
const MAX_CELLS: usize = 40_000_000;

pub(super) type Cell = [i32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bounds {
    pub(super) min: Cell,
    pub(super) max: Cell,
}

impl Bounds {
    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let a = [self.min[0].max(other.min[0]), self.min[1].max(other.min[1])];
        let b = [self.max[0].min(other.max[0]), self.max[1].min(other.max[1])];
        (a[0] <= b[0] && a[1] <= b[1]).then_some(Self { min: a, max: b })
    }

    pub(super) fn union(self, other: Self) -> Self {
        Self {
            min: [self.min[0].min(other.min[0]), self.min[1].min(other.min[1])],
            max: [self.max[0].max(other.max[0]), self.max[1].max(other.max[1])],
        }
    }

    pub(super) fn expanded(self, cells: i32) -> Self {
        Self {
            min: self.min.map(|i| i - cells),
            max: self.max.map(|i| i + cells),
        }
    }

    fn single(cell: Cell) -> Self {
        Self {
            min: cell,
            max: cell,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Shape<'a> {
    Area(&'a [HorizontalPoint], &'a [Vec<HorizontalPoint>]),
    Path(&'a [HorizontalPoint]),
    Point(HorizontalPoint),
}

impl Shape<'_> {
    pub(super) fn bounds(self) -> io::Result<Bounds> {
        match self {
            Self::Area(outer, holes) => {
                let bounds = ring_bounds(outer)?;
                for hole in holes {
                    let inner = ring_bounds(hole)?;
                    if bounds.intersection(inner) != Some(inner) {
                        return Err(invalid("Внутреннее кольцо OSM выходит за внешний контур"));
                    }
                }
                Ok(bounds)
            }
            Self::Path(points) => point_bounds(points),
            Self::Point(point) => Ok(Bounds::single(cell_at(point)?)),
        }
    }

    pub(super) fn touches_origin(self, radius: f64) -> bool {
        let Self::Area(outer, holes) = self else {
            return false;
        };
        let rings = std::iter::once(outer).chain(holes.iter().map(Vec::as_slice));
        rings
            .flat_map(|ring| ring.windows(2))
            .any(|pair| distance_to_origin_2(pair[0], pair[1]) <= radius * radius)
            || (covers_origin(outer) && !holes.iter().any(|ring| covers_origin(ring)))
    }
}

fn ring_bounds(points: &[HorizontalPoint]) -> io::Result<Bounds> {
    if points.len() < 4 || points.first() != points.last() {
        return Err(invalid("У острова найдено разомкнутое кольцо OSM"));
    }
    let bounds = point_bounds(points)?;
    let origin = points[0];
    let signed_area = points.windows(2).fold(0.0, |area, pair| {
        let (ax, az) = (pair[0].x_m - origin.x_m, pair[0].z_m - origin.z_m);
        let (bx, bz) = (pair[1].x_m - origin.x_m, pair[1].z_m - origin.z_m);
        area + ax * bz - az * bx
    });
    if signed_area == 0.0 {
        return Err(invalid("У острова найден вырожденный контур OSM"));
    }
    Ok(bounds)
}

fn point_bounds(points: &[HorizontalPoint]) -> io::Result<Bounds> {
    let Some(first) = points.first() else {
        return Err(invalid("У острова найден пустой контур OSM"));
    };
    points[1..]
        .iter()
        .try_fold(Bounds::single(cell_at(*first)?), |bounds, &point| {
            Ok(bounds.union(Bounds::single(cell_at(point)?)))
        })
}

fn cell_at(point: HorizontalPoint) -> io::Result<Cell> {
    let cells = [point.x_m / STEP, point.z_m / STEP];
    if cells
        .iter()
        .any(|value| value.abs() > f64::from(i32::MAX / 4) || !value.is_finite())
    {
        return Err(invalid("Координата контура OSM вне точной сетки острова"));
    }
    Ok(cells.map(|value| value.floor() as i32))
}

fn distance_to_origin_2(a: HorizontalPoint, b: HorizontalPoint) -> f64 {
    let [dx, dz] = [b.x_m - a.x_m, b.z_m - a.z_m];
    let length_2 = dx * dx + dz * dz;
    let fraction = if length_2 == 0.0 {
        0.0
    } else {
        (-(a.x_m * dx + a.z_m * dz) / length_2).clamp(0.0, 1.0)
    };
    let x = dx.mul_add(fraction, a.x_m);
    let z = dz.mul_add(fraction, a.z_m);
    x * x + z * z
}

fn covers_origin(ring: &[HorizontalPoint]) -> bool {
    ring.windows(2)
        .filter_map(|pair| scan_crossing(pair[0], pair[1], 0.0))
        .fold(false, |inside, x| inside ^ (x > 0.0))
}

fn scan_crossing(a: HorizontalPoint, b: HorizontalPoint, z: f64) -> Option<f64> {
    ((a.z_m > z) != (b.z_m > z)).then(|| a.x_m + (z - a.z_m) / (b.z_m - a.z_m) * (b.x_m - a.x_m))
}

pub(super) struct Grid {
    pub(super) bounds: Bounds,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) cells: Vec<bool>,
}

impl Grid {
    pub(super) fn new(bounds: Bounds) -> io::Result<Self> {
        let [width, height] = std::array::from_fn(|axis| {
            usize::try_from(i64::from(bounds.max[axis]) - i64::from(bounds.min[axis]) + 1)
                .unwrap_or(0)
        });
        let count = width
            .checked_mul(height)
            .filter(|&count| (1..=MAX_CELLS).contains(&count))
            .ok_or_else(|| {
                invalid("Исходные границы острова превышают бюджет сетки 40 млн ячеек")
            })?;
        Ok(Self {
            bounds,
            width,
            height,
            cells: vec![false; count],
        })
    }

    pub(super) fn has(&self, cell: Cell) -> bool {
        self.index(cell).is_some_and(|index| self.cells[index])
    }

    pub(super) fn occupied(&self) -> impl Iterator<Item = Cell> + '_ {
        self.cells
            .iter()
            .enumerate()
            .filter(|&(_, &set)| set)
            .map(|(index, _)| {
                [
                    self.bounds.min[0] + (index % self.width) as i32,
                    self.bounds.min[1] + (index / self.width) as i32,
                ]
            })
    }

    fn index(&self, cell: Cell) -> Option<usize> {
        let [x, z] = cell;
        let [first_x, first_z] = self.bounds.min;
        let [last_x, last_z] = self.bounds.max;
        ((first_x..=last_x).contains(&x) && (first_z..=last_z).contains(&z))
            .then(|| (z - first_z) as usize * self.width + (x - first_x) as usize)
    }

    fn neighbors_or_self(&self, [x, z]: Cell) -> bool {
        [[x, z], [x - 1, z], [x + 1, z], [x, z - 1], [x, z + 1]]
            .into_iter()
            .any(|cell| self.has(cell))
    }

    pub(super) fn touches(&self, shape: Shape<'_>, bounds: Bounds) -> io::Result<bool> {
        let Some(clipped) = self.bounds.intersection(bounds) else {
            return Ok(false);
        };
        if let Shape::Point(point) = shape {
            return Ok(self.neighbors_or_self(cell_at(point)?));
        }
        let mut probe = Self::new(clipped)?;
        probe.burn(shape)?;
        Ok(probe.occupied().any(|cell| self.neighbors_or_self(cell)))
    }

    pub(super) fn focused(&self, padding: i32) -> io::Result<Self> {
        let bounds = self
            .occupied()
            .map(Bounds::single)
            .reduce(Bounds::union)
            .ok_or_else(|| invalid("У острова нет занятой площади"))?;
        self.reframed(bounds.expanded(padding))
    }

    pub(super) fn include(&mut self, shape: Shape<'_>, padded: Bounds) -> io::Result<()> {
        let extent = self.bounds.union(padded);
        if extent != self.bounds {
            *self = self.reframed(extent)?;
        }
        self.burn(shape)
    }

    fn reframed(&self, extent: Bounds) -> io::Result<Self> {
        let mut result = Self::new(extent)?;
        if let Some(overlap) = self.bounds.intersection(extent) {
            let start = self
                .index(overlap.min)
                .ok_or_else(|| invalid("Смещение старой сетки"))?;
            let target = result
                .index(overlap.min)
                .ok_or_else(|| invalid("Смещение новой сетки"))?;
            let width = (overlap.max[0] - overlap.min[0] + 1) as usize;
            for row in 0..=(overlap.max[1] - overlap.min[1]) as usize {
                let source = start + row * self.width;
                let destination = target + row * result.width;
                result.cells[destination..destination + width]
                    .copy_from_slice(&self.cells[source..source + width]);
            }
        }
        Ok(result)
    }

    pub(super) fn burn(&mut self, shape: Shape<'_>) -> io::Result<()> {
        match shape {
            Shape::Area(outer, holes) => self.burn_area(outer, holes)?,
            Shape::Path(points) => {
                for pair in points.windows(2) {
                    self.burn_edge(pair[0], pair[1]);
                }
            }
            Shape::Point(point) => {
                let [x, z] = cell_at(point)?;
                self.mark_run(z, x..=x);
            }
        }
        Ok(())
    }

    fn burn_area(
        &mut self,
        outer: &[HorizontalPoint],
        holes: &[Vec<HorizontalPoint>],
    ) -> io::Result<()> {
        let Some(working) = self.bounds.intersection(ring_bounds(outer)?) else {
            return Ok(());
        };
        let rings = || std::iter::once(outer).chain(holes.iter().map(Vec::as_slice));
        let mut crossings = Vec::new();
        for row in working.min[1]..=working.max[1] {
            let z = (f64::from(row) + 0.5) * STEP;
            crossings.clear();
            for edge in rings().flat_map(|ring| ring.windows(2)) {
                if let Some(x) = scan_crossing(edge[0], edge[1], z) {
                    crossings.push(x);
                }
            }
            crossings.sort_unstable_by(f64::total_cmp);
            let (pairs, remainder) = crossings.as_chunks::<2>();
            if !remainder.is_empty() {
                return Err(invalid("Нечётное число пересечений контура острова"));
            }
            for pair in pairs {
                let first = (pair[0] / STEP - 0.5).ceil() as i32;
                let last = (pair[1] / STEP - 0.5).floor() as i32;
                self.mark_run(row, first..=last);
            }
        }
        for edge in rings().flat_map(|ring| ring.windows(2)) {
            self.burn_edge(edge[0], edge[1]);
        }
        Ok(())
    }

    fn burn_edge(&mut self, a: HorizontalPoint, b: HorizontalPoint) {
        let first = ((a.z_m.min(b.z_m) / STEP).floor() as i32).max(self.bounds.min[1]);
        let last = ((a.z_m.max(b.z_m) / STEP).floor() as i32).min(self.bounds.max[1]);
        let slot = |x: f64| (x / STEP).floor() as i32;
        let dx = b.x_m - a.x_m;
        let dz = b.z_m - a.z_m;
        for row in first..=last {
            let z = f64::from(row) * STEP;
            let [x, next] = if dz == 0.0 {
                [a.x_m, b.x_m]
            } else {
                [z, z + STEP].map(|edge| dx.mul_add(((edge - a.z_m) / dz).clamp(0.0, 1.0), a.x_m))
            };
            self.mark_run(row, slot(x.min(next))..=slot(x.max(next)));
        }
    }

    fn mark_run(&mut self, z: i32, cells: RangeInclusive<i32>) {
        let first = self.bounds.min[0].max(*cells.start());
        let last = self.bounds.max[0].min(*cells.end());
        if first <= last
            && let (Some(start), Some(end)) = (self.index([first, z]), self.index([last, z]))
        {
            self.cells[start..=end].fill(true);
        }
    }

    pub(super) fn smooth_small_notches(&mut self) {
        let mut result = self.cells.clone();
        for (index, selected) in result.iter_mut().enumerate() {
            if *selected {
                continue;
            }
            let [x, z] = [
                self.bounds.min[0] + (index % self.width) as i32,
                self.bounds.min[1] + (index / self.width) as i32,
            ];
            *selected = [(1, 1), (1, -1), (-1, 1), (-1, -1)]
                .into_iter()
                .any(|(dx, dz)| {
                    self.has([x + dx, z]) && self.has([x, z + dz]) && self.has([x + dx, z + dz])
                });
        }
        self.cells = result;
    }

    pub(super) fn dilated(&self, metres: i32) -> io::Result<Self> {
        debug_assert!(metres >= 0);
        let vertical = (metres / STEP_M) as usize;
        let spans: Vec<usize> = (0..=vertical)
            .map(|offset| {
                let dz = (offset as i32) * STEP_M;
                (f64::from(metres * metres - dz * dz).sqrt() / STEP).floor() as usize
            })
            .collect();
        let runs: Vec<_> = self.cells.chunks_exact(self.width).map(row_runs).collect();
        let mut result = Self::new(self.bounds)?;
        let mut changes = vec![0i32; self.width + 1];
        for (z, target) in result.cells.chunks_exact_mut(self.width).enumerate() {
            changes.fill(0);
            let first = z.saturating_sub(vertical);
            let last = (z + vertical).min(self.height - 1);
            for (source, row) in runs.iter().enumerate().take(last + 1).skip(first) {
                let radius = spans[z.abs_diff(source)];
                for &(a, b) in row {
                    let start = (a as usize).saturating_sub(radius);
                    let stop = (b as usize + radius + 1).min(self.width);
                    changes[start] += 1;
                    changes[stop] -= 1;
                }
            }
            let mut count = 0i32;
            for (cell, &change) in target.iter_mut().zip(&changes) {
                count += change;
                *cell = count > 0;
            }
        }
        Ok(result)
    }
}

fn row_runs(row: &[bool]) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (index, set) in row.iter().copied().chain([false]).enumerate() {
        match (start, set) {
            (None, true) => start = Some(index),
            (Some(begin), false) => {
                ranges.push((begin as u32, (index - 1) as u32));
                start = None;
            }
            _ => {}
        }
    }
    ranges
}
