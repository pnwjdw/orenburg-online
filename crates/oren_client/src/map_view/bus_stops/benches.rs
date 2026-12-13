//! Authored furniture on a source-confirmed platform with verified pavement.

use super::{colored_mesh, metres};
use crate::map_profiles::{GEOM17, GEOM18, GEOM19, GEOM22};
use bevy::prelude::*;
use oren_mapgen::{
    chunks::ChunkId,
    tile_data::{Tile, dry_roadside_support},
};

pub(super) const THEATRE_STOP: i64 = 2_423_855_329;
pub(super) const THEATRE_TILE: ChunkId = ChunkId { x: 1, z: 3 };
pub(super) const PLATFORM_MM: [i32; 3] = [180_614, 28_067, 141_900];
pub(super) const BENCH_MM: [i32; 3] = [178_512, 28_122, 141_218];
const ROAD_YAW: f32 = f32::from_bits(1_073_021_879);
const FOOTPRINT_MM: [[i32; 3]; 9] = [
    [177_872, 28_101, 141_744],
    [177_778, 28_101, 141_481],
    [177_683, 28_101, 141_217],
    [178_606, 28_122, 141_482],
    BENCH_MM,
    [178_418, 28_122, 140_954],
    [179_341, 28_143, 141_219],
    [179_246, 28_143, 140_955],
    [179_152, 28_143, 140_692],
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bench {
    base_mm: [i32; 3],
    yaw: f32,
}

pub(super) fn prepare(
    tile: &Tile,
    index: Option<&str>,
    osm_id: i64,
    base_mm: [i32; 3],
    yaw: f32,
) -> Option<Bench> {
    // OSM node 2423855329 has bench=yes. Its bench has no separate surveyed
    // position. This seat is an authored placement on that exact platform.
    if !matches!(index, Some(GEOM17 | GEOM18 | GEOM19 | GEOM22))
        || tile.id != THEATRE_TILE
        || osm_id != THEATRE_STOP
        || base_mm != PLATFORM_MM
        || (yaw - ROAD_YAW).abs() > 0.000_01
        || !yaw.is_finite()
        || !FOOTPRINT_MM
            .into_iter()
            .all(|point| dry_roadside_support(tile, point) == Some(point[1]))
    {
        return None;
    }
    Some(Bench {
        base_mm: BENCH_MM,
        yaw: ROAD_YAW - std::f32::consts::FRAC_PI_2,
    })
}

impl Bench {
    pub(super) fn transform(self, tile_origin: Vec3) -> Transform {
        Transform::from_translation(tile_origin + Vec3::from_array(self.base_mm.map(metres)))
            .with_rotation(Quat::from_rotation_y(self.yaw))
    }
}

pub(super) fn mesh() -> Mesh {
    const METAL: [f32; 4] = [0.10, 0.12, 0.125, 1.0];
    const WOOD: [[f32; 4]; 4] = [
        [0.29, 0.17, 0.087, 1.0],
        [0.34, 0.205, 0.107, 1.0],
        [0.31, 0.188, 0.092, 1.0],
        [0.32, 0.197, 0.100, 1.0],
    ];
    let seat = [-0.135, -0.045, 0.045, 0.135]
        .into_iter()
        .zip(WOOD)
        .map(|(z, color)| ([0.0, 0.433, z], [1.50, 0.046, 0.079], color));
    let feet = [-0.59, 0.59]
        .into_iter()
        .map(|x| ([x, 0.192, 0.0], [0.047, 0.446, 0.336], METAL));
    colored_mesh(seat.chain(feet))
}
