//! A high camera may simplify the merged groves independently of the tile.
//! Unloaded or unverified geometry always uses the ordinary detail policy.

use super::{ChunkId, Level, Tile, mm_to_m};
use oren_mapgen::{material::MapMaterial, streaming::Stream};
use std::collections::BTreeMap;

const ASCEND_M: f32 = 750.;
const DESCEND_M: f32 = 700.;
// Strict envelope above the highest verified tree support. Includes every
// branch, leaf card and the largest allowed scale of both tree variants.
const TREE_ENVELOPE_M: f32 = 12.;

#[derive(Default)]
pub(in crate::map_view) struct GroveLods(BTreeMap<ChunkId, Altitude>);

struct Altitude {
    ceiling: Option<f32>,
    elevated: bool,
}

impl Altitude {
    fn new(tile: &Tile) -> Self {
        let mut support = None;
        let mut maximum = None;
        for facet in tile.lods.iter().flatten() {
            let top = facet.triangle.iter().map(|p| p[1]).max();
            maximum = maximum.max(top);
            if matches!(
                MapMaterial::try_from(facet.material),
                Ok(MapMaterial::Terrain | MapMaterial::Green)
            ) {
                support = support.max(top);
            }
        }
        maximum = maximum.max(tile.collision.iter().flatten().map(|p| p[1]).max());
        let objects = tile.objects.iter().map(|obj| obj.point[1]).max();
        let ceiling = support.map(|ground| {
            let roots = objects.map_or(ground, |y| y.max(ground));
            let crown = mm_to_m(roots) + TREE_ENVELOPE_M;
            crown.max(mm_to_m(maximum.unwrap_or(ground)))
        });
        Self {
            ceiling,
            elevated: false,
        }
    }

    fn update(&mut self, camera_y: f32) {
        let threshold = if self.elevated { DESCEND_M } else { ASCEND_M };
        self.elevated =
            camera_y.is_finite() && self.ceiling.is_some_and(|top| camera_y - top > threshold);
    }
}

impl GroveLods {
    pub(in crate::map_view) fn update(&mut self, stream: &Stream, camera_y: f32) {
        // Generated trees require positive ground. Normal ground-level play
        // and a missing camera never need even a single tile scan.
        if !camera_y.is_finite() || camera_y <= DESCEND_M {
            self.0.clear();
            return;
        }
        self.0
            .retain(|&id, _| stream.render_level(id) == Some(Level::Near));
        for (id, usage, tile) in stream.ready() {
            if usage.render == Some(Level::Near) {
                self.0
                    .entry(id)
                    .or_insert_with(|| Altitude::new(tile))
                    .update(camera_y);
            }
        }
    }

    pub(in crate::map_view) fn level(&self, id: ChunkId, level: Level) -> Level {
        if level == Level::Near && self.0.get(&id).is_some_and(|state| state.elevated) {
            Level::Medium
        } else {
            level
        }
    }
}
