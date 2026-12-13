//! Roof shelter comes from the same signed Near facets as the rendered tile.

use bevy::{math::Vec3Swizzles, prelude::*};
use oren_mapgen::{chunks::ChunkId, material::MapMaterial, tile_data::Tile};

const COLUMNS: usize = 8;
const COLUMN_M: f32 = 32.0;
const EDGE_EPS: f32 = 0.0001;

#[derive(Clone, Copy)]
pub(super) struct Footprint {
    pub(super) min: Vec2,
    pub(super) max: Vec2,
    pub(super) bottom: f32,
}

impl Footprint {
    pub(super) fn point(point: Vec3) -> Self {
        Self {
            min: point.xz(),
            max: point.xz(),
            bottom: point.y,
        }
    }

    pub(super) fn quad([first, second, third, fourth]: [Vec3; 4]) -> Self {
        let min = first.min(second).min(third).min(fourth);
        let max = first.max(second).max(third).max(fourth);
        Self {
            min: min.xz(),
            max: max.xz(),
            bottom: min.y,
        }
    }
}

pub(in crate::map_view) struct Shelter {
    roofs: Vec<Roof>,
    columns: [Vec<usize>; COLUMNS * COLUMNS],
}

impl Shelter {
    pub(in crate::map_view) fn from_signed_tile(tile: &Tile) -> Self {
        let mut cover = Self {
            roofs: Vec::new(),
            columns: std::array::from_fn(|_| Vec::new()),
        };
        for face in &tile.lods[0] {
            if face.material != MapMaterial::BuildingRoof as u16 {
                continue;
            }
            let points = face.triangle.map(|point| {
                Vec3::from_array(point.map(|coordinate| (f64::from(coordinate) * 0.001) as f32))
            });
            if let Some(roof) = Roof::new(points) {
                cover.insert(roof);
            }
        }
        cover
    }

    fn insert(&mut self, roof: Roof) {
        let index = self.roofs.len();
        for x in column(roof.min.x)..=column(roof.max.x) {
            for z in column(roof.min.y)..=column(roof.max.y) {
                self.columns[x + z * COLUMNS].push(index);
            }
        }
        self.roofs.push(roof);
    }

    pub(super) fn blocks(&self, tile: ChunkId, area: Footprint) -> bool {
        let origin = Vec2::from_array(tile.origin_mm().map(|mm| (mm as f64 * 0.001) as f32));
        let Footprint { min, max, bottom } = area;
        let min = min - origin;
        let max = max - origin;
        (column(min.x)..=column(max.x)).any(|x| {
            (column(min.y)..=column(max.y)).any(|z| {
                self.columns[x + z * COLUMNS]
                    .iter()
                    .any(|&i| self.roofs[i].blocks(min, max, bottom))
            })
        })
    }
}

fn column(coordinate: f32) -> usize {
    ((coordinate / COLUMN_M).floor() as usize).min(COLUMNS - 1)
}

struct Roof {
    points: [Vec3; 3],
    min: Vec2,
    max: Vec2,
    highest: f32,
    normal: Vec3,
}

impl Roof {
    fn new([a, b, c]: [Vec3; 3]) -> Option<Self> {
        let normal = (b - a).cross(c - a);
        if normal.y == 0.0 {
            // A vertical face has no vertical shelter area.
            return None;
        }
        Some(Self {
            points: [a, b, c],
            min: a.min(b).min(c).xz(),
            max: a.max(b).max(c).xz(),
            highest: a.y.max(b.y).max(c.y),
            normal,
        })
    }

    fn blocks(&self, min: Vec2, max: Vec2, bottom: f32) -> bool {
        if bottom > self.highest + EDGE_EPS
            || min.x > self.max.x + EDGE_EPS
            || max.x < self.min.x - EDGE_EPS
            || min.y > self.max.y + EDGE_EPS
            || max.y < self.min.y - EDGE_EPS
        {
            return false;
        }
        let [a, b, c] = self.points.map(Vec3::xz);
        let center = (min + max) * 0.5;
        let half = (max - min) * 0.5;
        for edge in [b - a, c - b, a - c] {
            let axis = Vec2::new(-edge.y, edge.x).normalize_or_zero();
            let [x, y, z] = [a, b, c].map(|point| (point - center).dot(axis));
            let width = half.dot(axis.abs()) + EDGE_EPS;
            if x.min(y).min(z) > width || x.max(y).max(z) < -width {
                return false;
            }
        }
        if min != max {
            // Keep the entire streak outside under sloping roof edges. The
            // rooftop plane is affine, so its highest corner is an upper bound.
            return true;
        }
        let anchor = self.points[0];
        let offset = min - anchor.xz();
        let height = anchor.y - self.normal.xz().dot(offset) / self.normal.y;
        bottom <= height + EDGE_EPS
    }
}
