//! Low-pass only the synthetic 8 m island perimeter with integer coefficients.

use super::{Cell, HorizontalPoint, STEP_M};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};

type HalfMetres = [i64; 2];
type IndexedEdge = GeomWithData<Rectangle<[f64; 2]>, usize>;

const COEFFICIENTS: [i64; 5] = [1, 4, 6, 4, 1];
const DIVISOR: i64 = 16;
const MAX_DISPLACEMENT_HALF_M: i128 = 12;

pub(super) fn outline(ring: &[Cell]) -> Option<Vec<HorizontalPoint>> {
    if ring.len() < COEFFICIENTS.len() {
        return None;
    }
    let raw: Vec<HalfMetres> = ring
        .iter()
        .map(|point| point.map(|axis| i64::from(axis) * i64::from(STEP_M) * 2))
        .collect();
    let count = raw.len();
    let proposed: Vec<HalfMetres> = (0..count)
        .map(|index| {
            std::array::from_fn(|axis| {
                COEFFICIENTS
                    .into_iter()
                    .enumerate()
                    .map(|(j, weight)| raw[(index + count - 2 + j) % count][axis] * weight)
                    .sum::<i64>()
                    / DIVISOR
            })
        })
        .collect();
    if raw.iter().zip(&proposed).any(|(&from, &to)| {
        let [x, z] = difference(to, from);
        x * x + z * z > MAX_DISPLACEMENT_HALF_M * MAX_DISPLACEMENT_HALF_M
    }) || winding(&raw) != winding(&proposed)
    {
        return None;
    }
    let corners: Vec<_> = (0..count)
        .filter(|&index| {
            let from = proposed[(index + count - 1) % count];
            let pivot = proposed[index];
            let to = proposed[(index + 1) % count];
            let [x, z] = difference(pivot, from);
            let [a, b] = difference(to, pivot);
            x * b != z * a || x * a + z * b <= 0
        })
        .map(|index| proposed[index])
        .collect();
    if !simple(&corners) {
        return None;
    }

    let mut outline = corners
        .into_iter()
        .map(|[x, z]| HorizontalPoint {
            x_m: x as f64 * 0.5,
            z_m: z as f64 * 0.5,
        })
        .collect::<Vec<_>>();
    outline.push(outline[0]);
    Some(outline)
}

fn difference(to: HalfMetres, from: HalfMetres) -> [i128; 2] {
    std::array::from_fn(|axis| i128::from(to[axis]) - i128::from(from[axis]))
}

fn turn(a: HalfMetres, b: HalfMetres, c: HalfMetres) -> i128 {
    let [x, z] = difference(b, a);
    let [p, q] = difference(c, a);
    x * q - z * p
}

fn winding(points: &[HalfMetres]) -> i128 {
    let reference = points[0];
    points
        .iter()
        .copied()
        .zip(points.iter().copied().cycle().skip(1))
        .map(|(a, b)| turn(reference, a, b))
        .sum::<i128>()
        .signum()
}

fn bounds(a: HalfMetres, b: HalfMetres) -> AABB<[f64; 2]> {
    AABB::from_corners(a.map(|axis| axis as f64), b.map(|axis| axis as f64))
}

fn contains(p: HalfMetres, [a, b]: [HalfMetres; 2]) -> bool {
    (0..2).all(|axis| (a[axis].min(b[axis])..=a[axis].max(b[axis])).contains(&p[axis]))
}

fn intersects([a, b]: [HalfMetres; 2], [p, q]: [HalfMetres; 2]) -> bool {
    let sides_ab = [turn(a, b, p), turn(a, b, q)];
    let sides_pq = [turn(p, q, a), turn(p, q, b)];
    let straddle =
        |[left, right]: [i128; 2]| left != 0 && right != 0 && left.signum() != right.signum();
    straddle(sides_ab) && straddle(sides_pq)
        || sides_ab
            .into_iter()
            .zip([p, q])
            .any(|(side, point)| side == 0 && contains(point, [a, b]))
        || sides_pq
            .into_iter()
            .zip([a, b])
            .any(|(side, point)| side == 0 && contains(point, [p, q]))
}

fn simple(points: &[HalfMetres]) -> bool {
    let count = points.len();
    if count < 3 || winding(points) == 0 {
        return false;
    }
    let edges: Vec<_> = (0..count)
        .map(|i| [points[i], points[(i + 1) % count]])
        .collect();
    // Remaining collinear corners are overlaps, reversals or degenerate edges.
    if (0..count).any(|i| turn(points[i], points[(i + 1) % count], points[(i + 2) % count]) == 0) {
        return false;
    }
    let indexed: Vec<IndexedEdge> = edges
        .iter()
        .copied()
        .enumerate()
        .map(|(i, [a, b])| GeomWithData::new(Rectangle::from_aabb(bounds(a, b)), i))
        .collect();
    let index = RTree::bulk_load(indexed);
    for (i, [a, b]) in edges.iter().copied().enumerate() {
        if index
            .locate_in_envelope_intersecting(bounds(a, b))
            .any(|candidate| {
                let j = candidate.data;
                j > i + 1 && !(i == 0 && j == count - 1) && intersects([a, b], edges[j])
            })
        {
            return false;
        }
    }
    true
}
