//! Walk the selected raster's exterior and round its corners locally.

use super::{
    invalid,
    raster::{Cell, Grid, STEP_M},
};
use crate::{areas::Polygon, projection::HorizontalPoint};
use std::{collections::BTreeMap, io};

const DIRS: [Cell; 4] = [[1, 0], [0, 1], [-1, 0], [0, -1]];

pub(super) fn polygon(grid: &Grid) -> io::Result<Polygon> {
    let mut edges = BTreeMap::new();
    for [x, z] in grid.occupied() {
        let sides = [
            ([x, z - 1], [x, z]),
            ([x + 1, z], [x + 1, z]),
            ([x, z + 1], [x + 1, z + 1]),
            ([x - 1, z], [x, z + 1]),
        ];
        for (dir, (adjacent, start)) in sides.into_iter().enumerate() {
            if !grid.has(adjacent) {
                *edges.entry(start).or_insert(0u8) |= 1u8 << dir;
            }
        }
    }
    let (&start, &options) = edges
        .first_key_value()
        .ok_or_else(|| invalid("У острова нет внешней границы"))?;
    let mut cursor = start;
    let mut direction = options.trailing_zeros() as usize;
    let mut ring = Vec::new();
    loop {
        ring.push(cursor);
        let options = edges
            .get_mut(&cursor)
            .ok_or_else(|| invalid("Граница острова разомкнулась"))?;
        *options &= !(1u8 << direction);
        if *options == 0 {
            edges.remove(&cursor);
        }
        let [dx, dz] = DIRS[direction];
        cursor = [cursor[0] + dx, cursor[1] + dz];
        if cursor == start {
            break;
        }
        let options = *edges
            .get(&cursor)
            .ok_or_else(|| invalid("Граница острова разомкнулась"))?;
        // At a shared diagonal corner, follow the leftmost turn.
        direction = [(direction + 1) % 4, direction, (direction + 3) % 4]
            .into_iter()
            .find(|&candidate| options & (1u8 << candidate) != 0)
            .ok_or_else(|| invalid("Неоднозначный поворот границы острова"))?;
    }
    if !edges.is_empty() {
        return Err(invalid(
            "У результирующего острова несколько внешних границ",
        ));
    }
    let outline = outline(&ring)?;
    Ok(Polygon {
        outer: outline,
        holes: Vec::new(),
    })
}

fn rounded(ring: &[Cell]) -> io::Result<Vec<HorizontalPoint>> {
    let n = ring.len();
    let turns: Vec<_> = (0..n)
        .filter(|&i| {
            let [ax, az] = ring[(i + n - 1) % n];
            let [x, z] = ring[i];
            let [bx, bz] = ring[(i + 1) % n];
            (x - ax, z - az) != (bx - x, bz - z)
        })
        .map(|i| ring[i].map(|value| f64::from(value) * f64::from(STEP_M)))
        .collect();
    let n = turns.len();
    if n < 4 {
        return Err(invalid("Внешняя граница острова выродилась"));
    }
    let mut outline = Vec::with_capacity(n * 2 + 1);
    for (i, from) in turns.iter().copied().enumerate() {
        for to in [turns[(i + n - 1) % n], turns[(i + 1) % n]] {
            let [dx, dz] = [to[0] - from[0], to[1] - from[1]];
            let length = dx.hypot(dz);
            let factor = (0.5 * f64::from(STEP_M) / length).min(0.25);
            outline.push(HorizontalPoint {
                x_m: dx.mul_add(factor, from[0]),
                z_m: dz.mul_add(factor, from[1]),
            });
        }
    }
    outline.push(outline[0]);
    Ok(outline)
}

mod smooth;

fn outline(ring: &[Cell]) -> io::Result<Vec<HorizontalPoint>> {
    smooth::outline(ring).map_or_else(|| rounded(ring), Ok)
}
