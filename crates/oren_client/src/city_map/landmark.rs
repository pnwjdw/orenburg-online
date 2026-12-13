//! Source-pinned landmarks drawn as part of the city map canvas.

mod brands;
mod catalog;

use super::map_camera::MapCamera;
use crate::map_profiles::{GEOM17, GEOM18, GEOM19, GEOM22, GEOM27};
use dear_imgui_rs::{DrawListMut, Ui};
use oren_mapgen::{
    chunks::ChunkId,
    storage::{MapStorage, TileEntry},
};
use std::borrow::Cow;

const OSM_SOURCE: &str = "63d59aae20bd91f4cf321a5597549ba8f01d5c331ff8f03b41eb77867699e0df";
const THEATRE_TILE: ChunkId = ChunkId { x: 0, z: 3 };
const THEATRE_TILE_BYTES: u64 = 327_994;
const LABEL_SCALE_LIMIT: f64 = 2.5;

struct MapPin {
    index_sha256: &'static str,
    tile_sha256: &'static str,
}

const THEATRE_MAPS: &[MapPin] = &[
    MapPin {
        index_sha256: "fd7bc2bc918a4d7497ccdbc7e8e2944f1c876c023b248579a80c235a9bfdf1ef",
        tile_sha256: "24871f0e330059dee2fe95d892d958a6791c310a78cfa89b2bbb5c8d4e77e694",
    },
    MapPin {
        // Geom-13 changes only the road material in this theatre tile.
        index_sha256: "d00596c594e6849d44de5185c6b95f6dadbe562051554f791bbdc0e685eeec15",
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        // Geom-14 changes the distant coastal guard, outside this tile.
        index_sha256: "4a9facf7a7e674b9b3ce21014f64a93eb3e7eb8ac372913319e4d2cd5b8d4e66",
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: "69617204eae27a3d87645314eecb24e09df944428f450de89185aaeb12313701",
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: "0ca007c741dd5fb8c9bdfa61692eba9518dfe93df1fd0d54c62cb1bf2e28708f",
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: GEOM17,
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: GEOM18,
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: GEOM19,
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: GEOM22,
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
    MapPin {
        index_sha256: GEOM27,
        tile_sha256: "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b",
    },
];

pub(super) struct LandmarkLabel {
    pub(super) xz: [f64; 2],
    pub(super) text: Cow<'static, str>,
    style: Option<brands::Style>,
}

// OSM way 43838067. The anchor is the centroid of the signed building ring,
// rounded to the nearest millimetre inside the original footprint.
const THEATRE: LandmarkLabel = LandmarkLabel {
    xz: [199.429, 948.134],
    text: Cow::Borrowed("Драмтеатр · Советская улица, 26"),
    style: None,
};

pub(super) fn labels(map: &MapStorage) -> Vec<LandmarkLabel> {
    let mut labels: Vec<_> = theatre(map).into_iter().collect();
    catalog::extend(map, &mut labels);
    labels
}

fn theatre(map: &MapStorage) -> Option<LandmarkLabel> {
    let index = map.index();
    let label = admit(map.index_sha256(), &index.source.sha256, &index.tiles)?;
    map.load_tile(THEATRE_TILE).ok()?;
    Some(label)
}

fn admit(index: &str, source: &str, tiles: &[TileEntry]) -> Option<LandmarkLabel> {
    let pin = THEATRE_MAPS.iter().find(|pin| pin.index_sha256 == index)?;
    let accepted = source == OSM_SOURCE
        && tiles.iter().any(|tile| {
            tile.id() == THEATRE_TILE
                && tile.sha256 == pin.tile_sha256
                && tile.bytes == THEATRE_TILE_BYTES
        });
    accepted.then_some(THEATRE)
}

struct LabelLayout {
    dot: [f32; 2],
    background: [[f32; 2]; 2],
    text: [f32; 2],
}

pub(super) fn draw_labels(
    labels: &[LandmarkLabel],
    ui: &Ui,
    draw: &DrawListMut<'_>,
    view: MapCamera,
    canvas: [[f32; 2]; 2],
) {
    let mut occupied = Vec::new();
    for label in labels {
        let Some(layout) = label.layout(view, canvas, ui.calc_text_size(label.text.as_ref()))
        else {
            continue;
        };
        let bounds = layout.bounds();
        if occupied.iter().any(|&other| overlap(bounds, other)) {
            continue;
        }
        layout.draw(draw, label.text.as_ref(), label.style);
        occupied.push(bounds);
    }
}

fn overlap([lo, hi]: [[f32; 2]; 2], [other_lo, other_hi]: [[f32; 2]; 2]) -> bool {
    (0..2).all(|axis| lo[axis] <= other_hi[axis] + 4.0 && other_lo[axis] <= hi[axis] + 4.0)
}

impl LabelLayout {
    fn bounds(&self) -> [[f32; 2]; 2] {
        [
            std::array::from_fn(|axis| self.background[0][axis].min(self.dot[axis] - 3.0)),
            std::array::from_fn(|axis| self.background[1][axis].max(self.dot[axis] + 3.0)),
        ]
    }

    fn draw(&self, draw: &DrawListMut<'_>, text: &str, style: Option<brands::Style>) {
        if let Some(style) = style {
            style.draw_mark(draw, self.dot);
        } else {
            draw.add_circle(self.dot, 3.0, [0.82, 0.86, 0.91, 1.0])
                .filled(true)
                .build();
        }
        draw.add_rect(
            self.background[0],
            self.background[1],
            style.map_or([0.10, 0.14, 0.19, 0.96], brands::Style::background),
        )
        .filled(true)
        .rounding(4.0)
        .build();
        draw.add_text(self.text, [0.88, 0.91, 0.93, 1.0], text);
    }
}

impl LandmarkLabel {
    fn layout(
        &self,
        view: MapCamera,
        [near, far]: [[f32; 2]; 2],
        text: [f32; 2],
    ) -> Option<LabelLayout> {
        let [world_near, world_far] = view.visible_world();
        let width = far[0] - near[0];
        if world_far[0] - world_near[0] > LABEL_SCALE_LIMIT * f64::from(width)
            || text.iter().any(|value| !value.is_finite() || *value <= 0.0)
        {
            return None;
        }
        let dot = view.pixel_at(self.xz).map(|value| value as f32);
        if (0..2).any(|axis| !(near[axis] + 4.0..=far[axis] - 4.0).contains(&dot[axis])) {
            return None;
        }
        let box_width = text[0] + 12.0;
        let box_height = text[1] + 6.0;
        if box_height > far[1] - near[1] {
            return None;
        }
        let left = if dot[0] + 8.0 + box_width <= far[0] {
            dot[0] + 8.0
        } else {
            dot[0] - 8.0 - box_width
        };
        if left < near[0] {
            return None;
        }
        let top = (dot[1] - box_height * 0.5).clamp(near[1], far[1] - box_height);
        Some(LabelLayout {
            dot,
            background: [[left, top], [left + box_width, top + box_height]],
            text: [left + 6.0, top + 3.0],
        })
    }
}
