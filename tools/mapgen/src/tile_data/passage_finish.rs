//! Floor-material metadata for the single source-confirmed dry building passage.

use super::{Placement, Tile};
use crate::chunks::ChunkId;

pub(crate) const PATH: i64 = 296_881_385;
pub(crate) const TILE: ChunkId = ChunkId { x: 9, z: -1 };
pub(crate) const AXIS: [[i32; 2]; 2] = [[2_422_628, -131_984], [2_414_725, -144_420]];
// Intersections of the game-default footway strip (+/-1 m) with the exact wall edges.
// These four points are shared by both portal lining and floor material.
pub(crate) const CUTS: [[[i32; 2]; 2]; 2] = [
    [[2_421_762, -131_482], [2_423_494, -132_486]],
    [[2_413_859, -143_918], [2_415_591, -144_922]],
];

const KIND: u16 = 12;

fn marker() -> Placement {
    let [x, z] = local(AXIS[0]);
    // This is a rendering descriptor keyed to the source endpoint, without a model or collider.
    Placement {
        osm_id: PATH,
        kind: KIND,
        point: [x, 0, z],
    }
}

pub(crate) fn mark(tile: &mut Tile) {
    debug_assert_eq!(tile.id, TILE);
    tile.objects.push(marker());
}

fn local([x, z]: [i32; 2]) -> [i32; 2] {
    let [east, south] = TILE.origin_mm();
    [(i64::from(x) - east) as i32, (i64::from(z) - south) as i32]
}

/// Exact local X/Z polygon in millimetres for the admitted asphalt floor.
/// The same polygon spans the two proven portals. There is no asphalt metadata
/// in earlier map revisions or for unrelated OSM ways.
pub fn asphalt_mask(tile: &Tile) -> Option<[[i32; 2]; 4]> {
    if tile.id != TILE {
        return None;
    }
    let mut placements = tile
        .objects
        .iter()
        .filter(|placement| placement.kind == KIND && placement.osm_id == PATH);
    let [[a_left, a_right], [b_left, b_right]] = CUTS;
    (placements.next() == Some(&marker()) && placements.next().is_none())
        .then(|| [a_left, b_left, b_right, a_right].map(local))
}
