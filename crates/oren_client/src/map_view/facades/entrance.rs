//! The signed entrance=main point and its two original facade edges.

use oren_mapgen::{
    chunks::ChunkId,
    facade_geometry::{FeatureKey, FeatureKind, PanelVertex},
    facade_source::{FacadeKey, OsmBuildingId},
    material::MapMaterial,
    storage::{
        MapStorage, TileEntry,
        facades::{FacadeRecord, FacadeStorage, FacadeTile},
    },
    tile_data::Tile,
};

const TILE: ChunkId = ChunkId { x: 4, z: -25 };
const OSM_SHA: &str = "63d59aae20bd91f4cf321a5597549ba8f01d5c331ff8f03b41eb77867699e0df";
const MAP_TILE_SHA: &str = "5273a40a4841599856c1d99e417d2d6eb0b901f2e12da19f318da04dcf25c812";
const FACADE_TILE_SHA: &str = "413c8e1732e1144ccbed22c6fd35a4207dabc718453574779e853f84da6ef0f7";
const GEOM_15: (&str, &str) = (
    crate::map_profiles::GEOM15,
    "742b6848f44ab6b79ffb22a1cddde5226d9b3ea589cd63c62a526900087a1e0f",
);
const GEOM_17: (&str, &str) = (
    crate::map_profiles::GEOM17,
    "173d264b0e26dedd70521b72e9053ac37104015745bd39f45414ff74e172172e",
);
const GEOM_18: (&str, &str) = (
    crate::map_profiles::GEOM18,
    "8d84cd9c6908cb039d4c8bde1cf2f22be077bdd2f4a41fb5cea8324fe2f06351",
);
// The main entrance sits on a vertex shared by two walls.
const NODE: i64 = 4_391_837_969;
const OWNER: FacadeKey = FacadeKey {
    source: OsmBuildingId::Way(44_555_781),
    polygon: 0,
};
const RING: u32 = 0;
const ANCHOR: [i32; 2] = [1_174_173, -6_369_696];
const WALLS: [[[i32; 2]; 2]; 2] = [
    [[1_149_801, -6_342_675], ANCHOR],
    [ANCHOR, [1_199_585, -6_397_863]],
];
// Each procedural leaf extends 550 mm along its source wall, then quantises to mm.
// The lower edge is just within the measured dry terrain (24.307–24.312 m).
const SPAN: [[[i32; 2]; 2]; 2] = [
    [[1_173_805, -6_369_288], ANCHOR],
    [ANCHOR, [1_174_541, -6_370_104]],
];
const HEIGHT: [i32; 2] = [24_305, 26_405];
const SEAM_U: u16 = 32_768;

pub(super) fn verified_records(
    map: &MapStorage,
    layer: &FacadeStorage,
    tile: &FacadeTile,
) -> Option<[FacadeRecord; 2]> {
    if tile.id != TILE
        || map.index().source.sha256 != OSM_SHA
        || !profile_matches(map.index_sha256(), layer.index_sha256())
        || !tile_matches(&map.index().tiles, MAP_TILE_SHA, 329_100)
        || !tile_matches(layer.tiles(), FACADE_TILE_SHA, 134_848)
    {
        return None;
    }
    let mut found = [false; WALLS.len()];
    for record in &tile.records {
        let key = record.key;
        if key.owner != OWNER || key.ring != RING {
            continue;
        }
        if key.kind == (FeatureKind::Entry { node_id: NODE }) {
            return None;
        }
        if let Some(wall) = WALLS.iter().position(|wall| *wall == key.wall) {
            found[wall] |= matches!(key.kind, FeatureKind::Window { .. });
        }
    }
    if found != [true, true] || !wall_backing(&map.load_tile(TILE).ok()?) {
        return None;
    }
    Some(records())
}

// The signed wall pair spans 23.870–30.870 m. Both halves must still have
// their two exact outward triangles in the Near mesh and collision surface.
fn wall_backing(tile: &Tile) -> bool {
    let [ox, oz] = TILE.origin_mm().map(|n| n as i32);
    let points = |[x, z]: [i32; 2]| [[x - ox, 23_870, z - oz], [x - ox, 30_870, z - oz]];
    tile.id == TILE
        && WALLS.into_iter().all(|[a, b]| {
            let [a0, a1] = points(a);
            let [b0, b1] = points(b);
            [[b0, b1, a1], [b0, a1, a0]].iter().all(|triangle| {
                tile.collision.contains(triangle)
                    && tile.lods[0].iter().any(|face| {
                        face.material == MapMaterial::BuildingWall as u16
                            && face.triangle == *triangle
                    })
            })
        })
}

fn profile_matches(map_sha: &str, facade_sha: &str) -> bool {
    [GEOM_15, GEOM_17, GEOM_18, crate::map_view::plaques::GEOM27].contains(&(map_sha, facade_sha))
}

fn tile_matches(tiles: &[TileEntry], sha: &str, bytes: u64) -> bool {
    tiles
        .binary_search_by_key(&TILE, TileEntry::id)
        .is_ok_and(|index| tiles[index].sha256 == sha && tiles[index].bytes == bytes)
}

fn records() -> [FacadeRecord; 2] {
    std::array::from_fn(|half| {
        let [left, right] = SPAN[half];
        let [left_u, right_u] = [[0, SEAM_U], [SEAM_U, u16::MAX]][half];
        let vertex = |[x, z]: [i32; 2], y, u, v| PanelVertex {
            position_mm: [x, y, z],
            uv: [u, v],
        };
        let [floor, top] = HEIGHT;
        let a = vertex(left, floor, left_u, 0);
        let b = vertex(right, floor, right_u, 0);
        let c = vertex(right, top, right_u, u16::MAX);
        let d = vertex(left, top, left_u, u16::MAX);
        FacadeRecord {
            key: FeatureKey {
                owner: OWNER,
                ring: RING,
                wall: WALLS[half],
                kind: FeatureKind::Entry { node_id: NODE },
            },
            triangles: [[a, b, c], [a, c, d]],
        }
    })
}

// The painted metal finish is procedural; the source records a location and use only.
pub(super) fn finish() -> Vec<u8> {
    let size = super::window_finish::SIZE;
    let mut texture = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let color = if x <= 1 || x >= size - 2 || y >= size - 2 {
                [122, 125, 116, 255]
            } else if x == size / 2 || y <= 1 {
                [52, 56, 52, 255]
            } else if (12..=14).contains(&x) && (14..=17).contains(&y) {
                [151, 145, 124, 255]
            } else if ((x * 3 + y * 7) % 17) < 2 {
                [78, 86, 81, 255]
            } else {
                [86, 94, 88, 255]
            };
            texture.extend(color);
        }
    }
    texture
}
