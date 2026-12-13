//! Select the coastal terrain band and keep enclosed deep-water cells connected.

use crate::chunks::ChunkId;
use std::collections::{BTreeMap, VecDeque};

const COAST_BAND_M: f64 = 440.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TerrainTile {
    pub(super) id: ChunkId,
    pub(super) restored: bool,
}

pub(super) fn select(
    low: ChunkId,
    high: ChunkId,
    mut shore_at_center: impl FnMut(ChunkId) -> Option<f64>,
) -> Vec<TerrainTile> {
    let mut terrain = Vec::new();
    let mut missing = BTreeMap::new();
    for z in low.z..=high.z {
        for x in low.x..=high.x {
            let id = ChunkId { x, z };
            match shore_at_center(id) {
                // A rejected center is over 440 m seaward. A 256 m cell has a
                // corner radius of 181.02 m, so every restored point stays offshore.
                Some(distance) if distance < -COAST_BAND_M => {
                    missing.insert(id, true);
                }
                Some(_) => {
                    terrain.push(TerrainTile {
                        id,
                        restored: false,
                    });
                }
                None => {
                    missing.insert(id, false);
                }
            }
        }
    }

    // An omitted cell can be represented by the runtime ocean only when a
    // chain of omitted cells joins it to the exterior along full shared sides.
    let mut exterior: VecDeque<_> = missing
        .keys()
        .copied()
        .filter(|id| id.x == low.x || id.x == high.x || id.z == low.z || id.z == high.z)
        .collect();
    for id in &exterior {
        missing.remove(id);
    }
    while let Some(ChunkId { x, z }) = exterior.pop_front() {
        for (x, z) in [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)] {
            let id = ChunkId { x, z };
            if missing.remove(&id).is_some() {
                exterior.push_back(id);
            }
        }
    }

    terrain.extend(
        missing.into_iter().filter_map(|(id, deep_water)| {
            deep_water.then_some(TerrainTile { id, restored: true })
        }),
    );
    terrain.sort_unstable_by_key(|item| (item.id.z, item.id.x));
    terrain
}
