//! Road direction recovered at a seam between adjacent verified map tiles.

use bevy::math::DVec2;
use oren_mapgen::{chunks::ChunkId, tile_data::Tile};

const RADIUS_MM: f64 = 24_000.0;
const MIN_LENGTH_MM: f64 = 4_000.0;
const COMPETING_DISTANCE_MM: f64 = 1_000.0;

#[derive(Clone, Copy)]
struct Candidate {
    direction: DVec2,
    distance_mm: f64,
    continues_source: bool,
}

pub(super) fn nearby_road_tile(id: ChunkId, [x, z]: [i32; 2]) -> Option<ChunkId> {
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let offset = |coordinate: i32| {
        let coordinate = f64::from(coordinate);
        if coordinate <= RADIUS_MM {
            -1
        } else if width as f64 - coordinate <= RADIUS_MM {
            1
        } else {
            0
        }
    };
    let [dx, dz] = [x, z].map(offset);
    // Corners can have a competing projection from an unchecked diagonal.
    if (dx == 0) == (dz == 0) {
        return None;
    }
    Some(ChunkId {
        x: id.x.checked_add(dx)?,
        z: id.z.checked_add(dz)?,
    })
}

/// Recover a road direction from a line clipped at the boundary of the stop tile.
///
/// The caller supplies cardinal neighbors read from the same verified map and
/// only attempts this when the stop has no usable in-tile direction.
pub(super) fn street_yaw_across_seam(
    tile: &Tile,
    point: [i32; 2],
    neighbours: &[&Tile],
) -> Option<f32> {
    let [x, z] = point.map(f64::from);
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let width = width as f64;
    let near_edge = |axis: f64| axis <= RADIUS_MM || width - axis <= RADIUS_MM;
    // A corner can introduce a competing direction from a diagonal tile.
    if near_edge(x) && near_edge(z) {
        return None;
    }
    let point = DVec2::new(x, z);
    let mut candidates = Vec::new();
    for neighbour in neighbours {
        let dx = i64::from(neighbour.id.x) - i64::from(tile.id.x);
        let dz = i64::from(neighbour.id.z) - i64::from(tile.id.z);
        let (axis, seam) = match (dx, dz) {
            (-1, 0) => (0, 0.0),
            (1, 0) => (0, width),
            (0, -1) => (1, 0.0),
            (0, 1) => (1, width),
            _ => continue,
        };
        if (point[axis] - seam).abs() > RADIUS_MM {
            continue;
        }
        let shift = DVec2::new(dx as f64 * width, dz as f64 * width);
        for &[a, b] in &neighbour.minimap_lines {
            let [a, b] = if a <= b { [a, b] } else { [b, a] };
            let [a, b] = [a, b].map(|p| DVec2::from_array(p.map(f64::from)) + shift);
            let delta = b - a;
            let length = delta.length();
            if length < MIN_LENGTH_MM {
                continue;
            }
            let direction = delta / length;
            let projected = (point - a).dot(direction);
            if !(0.0..=length).contains(&projected) {
                continue;
            }
            let distance_mm = point.distance(a + projected * direction);
            if distance_mm > RADIUS_MM {
                continue;
            }
            let continues_source =
                [(a, direction), (b, -direction)]
                    .into_iter()
                    .any(|(end, onward)| {
                        end[axis] == seam && source_reaches_seam(tile, point, end, onward)
                    });
            candidates.push(Candidate {
                direction,
                distance_mm,
                continues_source,
            });
        }
    }
    let best = candidates.iter().min_by(|a, b| {
        a.distance_mm
            .total_cmp(&b.distance_mm)
            .then_with(|| b.continues_source.cmp(&a.continues_source))
            .then_with(|| a.direction.x.total_cmp(&b.direction.x))
            .then_with(|| a.direction.y.total_cmp(&b.direction.y))
    })?;
    let crossing = candidates.iter().any(|candidate| {
        candidate.distance_mm <= best.distance_mm + COMPETING_DISTANCE_MM
            && candidate.direction.dot(best.direction).abs() < 15.0_f64.to_radians().cos()
    });
    if !best.continues_source || crossing {
        return None;
    }
    Some(best.direction.x.atan2(best.direction.y) as f32)
}

fn source_reaches_seam(tile: &Tile, point: DVec2, end: DVec2, onward: DVec2) -> bool {
    // Integer endpoints must be the same before orientation can transfer.
    tile.minimap_lines.iter().any(|&edge| {
        let [a, b] = edge.map(|p| DVec2::from_array(p.map(f64::from)));
        let inward = if end == a {
            b - a
        } else if end == b {
            a - b
        } else {
            return false;
        };
        let length = inward.length();
        length >= MIN_LENGTH_MM
            && (point - end).dot(inward) < 0.0
            && (inward / length).dot(onward) < -0.05_f64.to_radians().cos()
    })
}
