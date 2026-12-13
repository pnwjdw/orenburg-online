//! Clip source triangles to a tile while sharing quantized positions on its seams.

use crate::chunks::{CHUNK_MM, ChunkId};

/// One global, millimetre-quantized position (X, Y up, Z).
pub type WorldVertex = [i32; 3];

/// Clip a triangle to horizontal tile limits, preserving winding and vertical walls.
pub fn clip_triangle(chunk: ChunkId, triangle: [WorldVertex; 3]) -> Vec<[WorldVertex; 3]> {
    let low_x = i64::from(chunk.x) * CHUNK_MM;
    let low_z = i64::from(chunk.z) * CHUNK_MM;
    let bounds = [
        (0, low_x, true),
        (0, low_x + CHUNK_MM, false),
        (2, low_z, true),
        (2, low_z + CHUNK_MM, false),
    ];
    let mut polygon = triangle
        .into_iter()
        .map(|point| point.map(f64::from))
        .collect::<Vec<_>>();
    let mut next = Vec::with_capacity(8);
    for (axis, edge, keep_greater) in bounds {
        let Some(&previous) = polygon.last() else {
            return Vec::new();
        };
        let edge = edge as f64;
        let inside = |point: [f64; 3]| {
            if keep_greater {
                point[axis] >= edge
            } else {
                point[axis] <= edge
            }
        };
        let mut previous = previous;
        let mut inside_previous = inside(previous);
        for &point in &polygon {
            let inside_current = inside(point);
            if inside_current != inside_previous {
                let t = (edge - previous[axis]) / (point[axis] - previous[axis]);
                let mut crossing = std::array::from_fn(|index| {
                    (point[index] - previous[index]).mul_add(t, previous[index])
                });
                crossing[axis] = edge;
                next.push(crossing);
            }
            if inside_current {
                next.push(point);
            }
            previous = point;
            inside_previous = inside_current;
        }
        std::mem::swap(&mut polygon, &mut next);
        next.clear();
    }
    let mut corners: Vec<_> = polygon
        .into_iter()
        .map(|point| point.map(|value| value.round() as i32))
        .collect();
    corners.dedup();
    if corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    let Some((&first, rest)) = corners.split_first() else {
        return Vec::new();
    };
    rest.windows(2)
        .map(|edge| [first, edge[0], edge[1]])
        .filter(|triangle| has_area(*triangle))
        .collect()
}

fn has_area([a, b, c]: [WorldVertex; 3]) -> bool {
    let delta = |point: WorldVertex| {
        std::array::from_fn::<_, 3, _>(|index| i128::from(point[index]) - i128::from(a[index]))
    };
    let b = delta(b);
    let c = delta(c);
    (0..3).any(|index| {
        let j = (index + 1) % 3;
        let k = (index + 2) % 3;
        b[j] * c[k] - b[k] * c[j] != 0
    })
}
