//! Close the measured divider gap at the Invertor's three-lane exit.

use super::{AVENUE, Face, MARKING_CLEARANCE_MM, NEAR_ONLY, NODE, RING, XZ_MM, flag, value};
use crate::{
    chunks::ChunkId, extract::CityExtract, material::MapMaterial, tags::road_width,
    tile_builder::Tiles, tile_mesh::WorldVertex,
};
use std::io;

const APPROACH: i64 = 236_360_819;
const FACTORY_TILE: ChunkId = ChunkId { x: 12, z: -18 };
// World XZ in mm. Each pair is the unbroken end edge of an existing
// 130 mm divider. The section centres are 131 mm apart.
const APPROACH_EDGE: [[i32; 2]; 2] = [[3_102_240, -4_588_751], [3_102_354, -4_588_814]];
const AVENUE_EDGE: [[i32; 2]; 2] = [[3_102_179, -4_588_873], [3_102_297, -4_588_927]];
const ROAD_SUPPORT: [[[i32; 2]; 3]; 2] = [
    [[27054, 20554], [36606, 16193], [34136, 10783]],
    [[29665, 21123], [31831, 18373], [29847, 19279]],
];

pub(super) struct Divider {
    shared_y_mm: i32,
    end_edges_seen: [bool; 2],
}

impl Divider {
    pub(super) fn for_city(city: &CityExtract, shared_y_mm: i32) -> Option<Self> {
        if !supports_join(city) {
            return None;
        }
        shared_y_mm.checked_add(MARKING_CLEARANCE_MM)?;
        Some(Self::new(shared_y_mm))
    }

    fn new(shared_y_mm: i32) -> Self {
        Self {
            shared_y_mm,
            end_edges_seen: [false; 2],
        }
    }

    pub(super) fn observe(&mut self, id: i64, face: Face) {
        let index = match id {
            APPROACH => 0,
            AVENUE => 1,
            _ => return,
        };
        let edge = self.edges()[index];
        if edge.into_iter().all(|point| face.contains(&point)) {
            self.end_edges_seen[index] = true;
        }
    }

    pub(super) fn emit(self, tiles: &mut Tiles) -> io::Result<()> {
        if self.end_edges_seen != [true; 2] || !self.has_measured_support(tiles) {
            return Ok(());
        }
        let [[near_left, near_right], [far_left, far_right]] = self.edges();
        for face in [
            [near_left, near_right, far_right],
            [near_left, far_right, far_left],
        ] {
            tiles.triangle(face, MapMaterial::RoadMarking as u16, NEAR_ONLY, false)?;
        }
        Ok(())
    }

    fn edges(&self) -> [[WorldVertex; 2]; 2] {
        let y = self.shared_y_mm + MARKING_CLEARANCE_MM;
        [APPROACH_EDGE, AVENUE_EDGE].map(|edge| edge.map(|[x, z]| [x, y, z]))
    }

    fn has_measured_support(&self, tiles: &Tiles) -> bool {
        let Some(tile) = tiles.existing(FACTORY_TILE) else {
            return false;
        };
        ROAD_SUPPORT.iter().all(|corners| {
            let surface = corners.map(|[x, z]| [x, self.shared_y_mm, z]);
            tile.lods[0].iter().any(|face| {
                face.material == MapMaterial::Road as u16
                    && surface.iter().all(|point| face.triangle.contains(point))
            })
        })
    }
}

fn supports_join(city: &CityExtract) -> bool {
    [
        (APPROACH, 3, Some("roundabout"), false),
        (AVENUE, 3, None, true),
        (RING, 2, Some("roundabout"), true),
    ]
    .into_iter()
    .all(|(id, lanes, junction, starts_here)| {
        let Some(way) = city.ways.get(&id) else {
            return false;
        };
        let tags = super::borrowed(&way.tags);
        let nodes = &way.geometry.source_nodes;
        let (terminal, position) = if starts_here {
            (nodes.first(), way.geometry.positions.first())
        } else {
            (nodes.last(), way.geometry.positions.last())
        };
        terminal == Some(&NODE)
            && position.is_some_and(|&p| super::point_mm(p).is_ok_and(|p| [p.x, p.z] == XZ_MM))
            && way.geometry.uses.contains(&crate::ways::WayUse::Road)
            && value(&tags, "highway") == Some("primary")
            && value(&tags, "surface") == Some("asphalt")
            && value(&tags, "junction") == junction
            && value(&tags, "oneway") == Some("yes")
            && value(&tags, "layer").unwrap_or("0") == "0"
            && !flag(&tags, "bridge")
            && !flag(&tags, "tunnel")
            && road_width(&tags, true).is_some_and(|w| {
                w.lanes == lanes && (w.carriageway - 3.5 * f64::from(lanes)).abs() < 0.002
            })
    })
}
