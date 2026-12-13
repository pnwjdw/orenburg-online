//! Reconcile two verified same-grade carriageways at their shared source node.

use super::{
    ALL_LEVELS, HorizontalPoint, LinearProfile, NEAR_ONLY, borrowed, flag, invalid, junction,
    length, lerp, point_mm, road_width, value, vertex,
};
use crate::{
    extract::CityExtract, material::MapMaterial, tile_builder::Tiles, tile_mesh::WorldVertex,
    ways::WayUse,
};
use std::io;

mod divider;

const NODE: i64 = 454_952_329;
const XZ_MM: [i32; 2] = [3_103_830, -4_589_626];
const RING: i64 = 38_480_485;
const AVENUE: i64 = 38_480_492;
// The common footprint reaches 14.773 m, but its enclosing source triangles
// use section vertices as far as 18.707 m from the node.
const SHARED_RADIUS_M: f64 = 19.0;
const SHARED_RADIUS_MM: f64 = 19_000.0;
const APPROACH_RADIUS_M: f64 = 32.0;
const MARKING_CLEARANCE_MM: i32 = 5;
type Face = [WorldVertex; 3];

pub(super) struct Join {
    point: HorizontalPoint,
    shared_height_m: f64,
    shared_y_mm: i32,
    avenue: Vec<Face>,
    ring: Vec<Face>,
    ring_markings: Vec<Face>,
    divider: Option<divider::Divider>,
}

impl Join {
    pub(super) fn for_city(
        city: &CityExtract,
        road_height: impl FnOnce(HorizontalPoint) -> Option<f64>,
    ) -> io::Result<Option<Self>> {
        let source = |id, lanes| {
            let way = city.ways.get(&id)?;
            let tags = borrowed(&way.tags);
            let width = road_width(&tags, true)?;
            if !way.geometry.uses.contains(&WayUse::Road)
                || flag(&tags, "bridge")
                || flag(&tags, "tunnel")
                || value(&tags, "layer").unwrap_or("0").trim().parse::<i32>() != Ok(0)
                || width.lanes != lanes
                || (width.carriageway - 3.5 * f64::from(lanes)).abs() >= 0.002
            {
                return None;
            }
            let index = way
                .geometry
                .source_nodes
                .iter()
                .position(|&node| node == NODE)?;
            way.geometry.positions.get(index).copied()
        };
        let (Some(ring), Some(avenue)) = (source(RING, 2), source(AVENUE, 3)) else {
            return Ok(None);
        };
        let matches = |point| point_mm(point).is_ok_and(|point| [point.x, point.z] == XZ_MM);
        if !matches(ring) || !matches(avenue) {
            return Ok(None);
        }
        let y = road_height(avenue).ok_or_else(|| invalid("Нет высоты общего узла у Инвертора"))?;
        let [_, shared_y_mm, _] = vertex(avenue, y)?;
        Ok(Some(Self {
            point: avenue,
            shared_height_m: y,
            shared_y_mm,
            avenue: Vec::new(),
            ring: Vec::new(),
            ring_markings: Vec::new(),
            divider: divider::Divider::for_city(city, shared_y_mm),
        }))
    }

    pub(super) fn grade(&self, id: i64, profile: &mut LinearProfile) {
        if !matches!(id, RING | AVENUE) {
            return;
        }
        for section in &mut profile.0 {
            let center = lerp(section.left, section.right, 0.5);
            let distance = length(center, self.point);
            let blend = ((distance - SHARED_RADIUS_M) / (APPROACH_RADIUS_M - SHARED_RADIUS_M))
                .clamp(0.0, 1.0);
            if blend < 1.0 {
                let eased = blend * blend * (3.0 - 2.0 * blend);
                section.base =
                    (section.base - self.shared_height_m).mul_add(eased, self.shared_height_m);
            }
        }
    }

    pub(super) fn defer(&mut self, id: i64, face: Face) -> bool {
        if !matches!(id, RING | AVENUE) || !self.shared_face(face, 0) {
            return false;
        }
        if id == AVENUE {
            self.avenue.push(face);
            false
        } else {
            self.ring.push(face);
            true
        }
    }

    pub(super) fn defer_marking(&mut self, id: i64, face: Face) -> bool {
        if let Some(divider) = &mut self.divider {
            divider.observe(id, face);
        }
        if id != RING || !self.shared_face(face, MARKING_CLEARANCE_MM) {
            return false;
        }
        self.ring_markings.push(face);
        true
    }

    fn shared_face(&self, face: Face, offset: i32) -> bool {
        let [cx, cz] = XZ_MM.map(f64::from);
        face.iter().all(|&[x, y, z]| {
            y == self.shared_y_mm + offset
                && (f64::from(x) - cx).hypot(f64::from(z) - cz) <= SHARED_RADIUS_MM
        })
    }

    pub(super) fn emit(self, tiles: &mut Tiles) -> io::Result<()> {
        for face in self.ring {
            for part in junction::trim_flat_road(face, &self.avenue, 0) {
                tiles.triangle(part, MapMaterial::Road as u16, ALL_LEVELS, true)?;
            }
        }
        // The retained pavement owns the lane lines inside the common surface.
        // Leave the ring's original line on its own approach.
        for face in self.ring_markings {
            for part in junction::trim_flat_road(face, &self.avenue, MARKING_CLEARANCE_MM) {
                tiles.triangle(part, MapMaterial::RoadMarking as u16, NEAR_ONLY, false)?;
            }
        }
        if let Some(divider) = self.divider {
            divider.emit(tiles)?;
        }
        Ok(())
    }
}
