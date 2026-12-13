//! Exact horizontal clipping at the boundaries of 256-metre map chunks.

use crate::projection::HorizontalPoint;
use std::cmp::Ordering;

const MM_PER_M: f64 = 1000.0;
pub(crate) const CHUNK_MM: i64 = 256_000;

/// A quantized point in the world-wide horizontal coordinate system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointMm {
    /// East of the map origin, in millimetres.
    pub x: i32,
    /// South of the map origin, in millimetres.
    pub z: i32,
}

impl PointMm {
    /// Round projected coordinates onto the shared millimetre grid.
    pub fn from_projection(point: HorizontalPoint) -> Option<Self> {
        fn round(coordinate: f64) -> Option<i32> {
            let rounded = (coordinate * MM_PER_M).round();
            (f64::from(i32::MIN)..=f64::from(i32::MAX))
                .contains(&rounded)
                .then_some(rounded as i32)
        }
        Some(Self {
            x: round(point.x_m)?,
            z: round(point.z_m)?,
        })
    }
}

/// Signed chunk coordinates relative to the origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd)]
pub struct ChunkId {
    /// Signed column to the east.
    pub x: i32,
    /// Signed row to the south.
    pub z: i32,
}

impl ChunkId {
    /// Signed global X/Z of this tile's local origin, in millimetres.
    pub fn origin_mm(self) -> [i64; 2] {
        [i64::from(self.x) * CHUNK_MM, i64::from(self.z) * CHUNK_MM]
    }

    /// Locate a point in the half-open grid used to assign objects.
    pub fn containing(point: PointMm) -> Self {
        Self {
            x: i64::from(point.x).div_euclid(CHUNK_MM) as i32,
            z: i64::from(point.z).div_euclid(CHUNK_MM) as i32,
        }
    }

    /// Clip an edge to the closed chunk so neighboring meshes share both endpoints.
    pub fn clip_edge(self, a: PointMm, b: PointMm) -> Option<[PointMm; 2]> {
        let axes = [(a.x, b.x, self.x), (a.z, b.z, self.z)];
        let mut first = Fraction::new(0, 1);
        let mut last = Fraction::new(1, 1);
        for (start, end, index) in axes {
            let start = i64::from(start);
            let delta = i64::from(end) - start;
            let low = i64::from(index) * CHUNK_MM - start;
            let high = low + CHUNK_MM;
            if delta == 0 {
                if low > 0 || high < 0 {
                    return None;
                }
                continue;
            }
            let near = Fraction::new(low, delta);
            let far = Fraction::new(high, delta);
            first = first.max(near.min(far));
            last = last.min(near.max(far));
        }
        (first <= last).then(|| [first.point(a, b), last.point(a, b)])
    }
}

#[derive(Clone, Copy)]
struct Fraction {
    num: i64,
    den: i64,
}

impl Fraction {
    fn new(num: i64, den: i64) -> Self {
        if den < 0 {
            Self {
                num: -num,
                den: -den,
            }
        } else {
            Self { num, den }
        }
    }

    fn point(self, a: PointMm, b: PointMm) -> PointMm {
        let coordinate = |start: i32, end: i32| {
            let den = i128::from(self.den);
            let start = i128::from(start);
            let next = start * den + (i128::from(end) - start) * i128::from(self.num);
            let sign = next.signum();
            (sign * ((next.abs() + den / 2) / den)) as i32
        };
        PointMm {
            x: coordinate(a.x, b.x),
            z: coordinate(a.z, b.z),
        }
    }
}

impl PartialEq for Fraction {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Fraction {}

impl PartialOrd for Fraction {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Fraction {
    fn cmp(&self, other: &Self) -> Ordering {
        let left = i128::from(self.num) * i128::from(other.den);
        let right = i128::from(other.num) * i128::from(self.den);
        left.cmp(&right)
    }
}
