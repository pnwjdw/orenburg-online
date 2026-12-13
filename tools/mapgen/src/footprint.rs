//! Select and fill the largest connected city footprint on a working raster.

use std::collections::VecDeque;

/// Keep the largest four-connected region and fill holes enclosed by it.
/// Equal-sized regions are ordered by their first cell in row-major order.
pub fn dominant_region(width: usize, height: usize, occupied: &[bool]) -> Option<Vec<bool>> {
    let count = width.checked_mul(height)?;
    if count == 0 || count != occupied.len() || u32::try_from(count).is_err() {
        return None;
    }
    let mut labels = vec![0u32; count];
    let mut queue = VecDeque::new();
    let mut best = (0usize, 0u32);
    let mut next = 1u32;
    for start in 0..count {
        if !occupied[start] || labels[start] != 0 {
            continue;
        }
        let label = next;
        next = next.checked_add(1)?;
        labels[start] = label;
        queue.push_back(start);
        let mut area = 0;
        while let Some(cell) = queue.pop_front() {
            area += 1;
            for neighbor in neighbors(cell, width, height).into_iter().flatten() {
                if occupied[neighbor] && labels[neighbor] == 0 {
                    labels[neighbor] = label;
                    queue.push_back(neighbor);
                }
            }
        }
        if area > best.0 {
            best = (area, label);
        }
    }
    if best.0 == 0 {
        return Some(vec![false; count]);
    }
    let mut outside = vec![false; count];
    let borders = (0..width)
        .flat_map(|x| [x, (height - 1) * width + x])
        .chain((0..height).flat_map(|z| [z * width, z * width + width - 1]));
    for border in borders {
        if labels[border] != best.1 && !outside[border] {
            outside[border] = true;
            queue.push_back(border);
        }
    }
    while let Some(cell) = queue.pop_front() {
        for neighbor in neighbors(cell, width, height).into_iter().flatten() {
            if labels[neighbor] != best.1 && !outside[neighbor] {
                outside[neighbor] = true;
                queue.push_back(neighbor);
            }
        }
    }
    for exterior in &mut outside {
        *exterior = !*exterior;
    }
    Some(outside)
}

fn neighbors(cell: usize, width: usize, height: usize) -> [Option<usize>; 4] {
    let x = cell % width;
    let z = cell / width;
    [
        (x > 0).then(|| cell - 1),
        (x + 1 < width).then(|| cell + 1),
        (z > 0).then(|| cell - width),
        (z + 1 < height).then(|| cell + width),
    ]
}
