//! Dry support shared by source node rendering and offline woodland placement.

use super::Tile;
use crate::{chunks::ChunkId, material::MapMaterial, tile_mesh::WorldVertex};
use std::{
    borrow::Borrow,
    collections::{BTreeMap, btree_map::Entry},
};

const PAVEMENT_CLEARANCE_MM: i32 = 150;

/// Find the positive physical terrain height beneath an unpaved, uncovered point.
pub fn dry_tree_support(tile: &Tile, at: [i32; 2]) -> Option<i32> {
    // Both render levels use the same physical ground, including on graded slopes.
    let mut ground = None::<i32>;
    let mut paved = None::<i32>;
    let mut cover = None::<i32>;
    for facet in &tile.lods[0] {
        let Ok(material) = MapMaterial::try_from(facet.material) else {
            continue;
        };
        let Some(y) = height_at(facet.triangle, at) else {
            continue;
        };
        match material {
            MapMaterial::Terrain | MapMaterial::Green
                if y > 0
                    && ground.is_none_or(|height| y > height)
                    && tile.collision.contains(&facet.triangle) =>
            {
                ground = Some(y);
            }
            MapMaterial::Road | MapMaterial::Sidewalk | MapMaterial::Rail => {
                paved = paved.max(Some(y));
            }
            MapMaterial::BuildingRoof | MapMaterial::Water => {
                cover = cover.max(Some(y));
            }
            _ => {}
        }
    }
    let y = ground?;
    (paved.is_none_or(|top| top < y - PAVEMENT_CLEARANCE_MM) && cover.is_none_or(|top| top < y))
        .then_some(y)
}

/// Resolve a mapped roadside post against the published physical terrain or sidewalk.
pub fn dry_roadside_support(tile: &Tile, point: WorldVertex) -> Option<i32> {
    dry_roadside_support_with_neighbours(tile, point, |_| None::<&Tile>)
}

/// An 85 mm base can straddle a tile edge. Each sample uses its signed owner.
/// The caller can provide adjacent tiles by identity, reading only those needed.
pub fn dry_roadside_support_with_neighbours<T: Borrow<Tile>>(
    tile: &Tile,
    [x, reported_y, z]: WorldVertex,
    mut load: impl FnMut(ChunkId) -> Option<T>,
) -> Option<i32> {
    let locations = [
        [x, z],
        [x.checked_sub(85)?, z],
        [x.checked_add(85)?, z],
        [x, z.checked_sub(85)?],
        [x, z.checked_add(85)?],
    ];
    let [span, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let (support, blocked) = if locations
        .iter()
        .flatten()
        .all(|&coordinate| (0..span).contains(&i64::from(coordinate)))
    {
        roadside_heights(tile, locations)
    } else {
        let mut neighbours = BTreeMap::<ChunkId, T>::new();
        let mut support = [None; 5];
        let mut blocked = [None; 5];
        for (index, [x, z]) in locations
            .into_iter()
            .map(|xz| xz.map(i64::from))
            .enumerate()
        {
            let id = ChunkId {
                x: tile
                    .id
                    .x
                    .checked_add(i32::try_from(x.div_euclid(span)).ok()?)?,
                z: tile
                    .id
                    .z
                    .checked_add(i32::try_from(z.div_euclid(span)).ok()?)?,
            };
            let owner = if id == tile.id {
                tile
            } else {
                let other = match neighbours.entry(id) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(load(id)?),
                };
                let other = T::borrow(other);
                if other.id != id {
                    return None;
                }
                other
            };
            let local = [x, z].map(|coordinate| coordinate.rem_euclid(span) as i32);
            ([support[index]], [blocked[index]]) = roadside_heights(owner, [local]);
        }
        (support, blocked)
    };
    let anchor = support[0]?;
    (anchor.abs_diff(reported_y) <= 350
        && support.into_iter().zip(blocked).all(|(floor, cover)| {
            floor.is_some_and(|y| anchor.abs_diff(y) <= 75 && cover.is_none_or(|top| top < y))
        }))
    .then_some(anchor)
}

fn roadside_heights<const N: usize>(
    tile: &Tile,
    locations: [[i32; 2]; N],
) -> ([Option<i32>; N], [Option<i32>; N]) {
    let mut support = [None; N];
    let mut blocked = [None; N];
    for facet in &tile.lods[0] {
        let Ok(material) = MapMaterial::try_from(facet.material) else {
            continue;
        };
        match material {
            MapMaterial::Terrain | MapMaterial::Green | MapMaterial::Sidewalk => {
                let heights = locations.map(|at| height_at(facet.triangle, at).filter(|&y| y > 0));
                if heights.iter().any(Option::is_some) && tile.collision.contains(&facet.triangle) {
                    for (top, height) in support.iter_mut().zip(heights) {
                        *top = (*top).max(height);
                    }
                }
            }
            MapMaterial::Water
            | MapMaterial::Road
            | MapMaterial::Rail
            | MapMaterial::BuildingRoof => {
                for (top, at) in blocked.iter_mut().zip(locations) {
                    *top = (*top).max(height_at(facet.triangle, at));
                }
            }
            _ => {}
        }
    }
    (support, blocked)
}

fn height_at(triangle: [WorldVertex; 3], [x, z]: [i32; 2]) -> Option<i32> {
    let [[ax, az], [bx, bz], [cx, cz]] =
        triangle.map(|[u, _, v]| [i64::from(u) - i64::from(x), i64::from(v) - i64::from(z)]);
    let weights = [bx * cz - bz * cx, cx * az - cz * ax, ax * bz - az * bx];
    let area = weights.iter().sum::<i64>();
    if area == 0 || weights.iter().any(|w| w.signum() == -area.signum()) {
        return None;
    }
    let height = weights
        .into_iter()
        .zip(triangle)
        .map(|(weight, [_, y, _])| weight as f64 * f64::from(y))
        .sum::<f64>();
    Some((height / area as f64).round() as i32)
}
