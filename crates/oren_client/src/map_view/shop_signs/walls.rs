//! Attach each shop to a complete collidable wall in its own tile.

use super::{Site, atlas::Grid};
use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology, prelude::*};
use oren_mapgen::{material::MapMaterial, tile_data::Tile};
use std::collections::BTreeSet;

pub(super) const WIDTH: f32 = 3.80;
pub(super) const HEIGHT: f32 = WIDTH / 5.0;
const MARGIN: f32 = WIDTH * 0.5 + 0.15;
const RANGE: f32 = 12.0;
const DEPTH: f32 = 0.085;
const FACES: [[usize; 4]; 6] = [
    [0, 1, 2, 3],
    [4, 7, 6, 5],
    [0, 4, 5, 1],
    [1, 5, 6, 2],
    [2, 6, 7, 3],
    [3, 7, 4, 0],
];

struct Wall {
    start: Vec2,
    along: Vec2,
    len: f32,
    centre_y: f32,
}

impl Wall {
    fn collect(tile: &Tile) -> Vec<Self> {
        let faces: BTreeSet<_> = tile.lods[0]
            .iter()
            .filter(|face| face.material == MapMaterial::BuildingWall as u16)
            .map(|face| face.triangle)
            .collect();
        if faces.is_empty() {
            return Vec::new();
        }
        let support: BTreeSet<_> = tile
            .collision
            .iter()
            .filter(|face| faces.contains(*face))
            .copied()
            .collect();
        let mut walls = Vec::new();
        // Mapgen emits [lower A, upper A, upper B] and [lower A, upper B, lower B].
        // Never stretch a board over a missing corner or a clipped doorway.
        for &[a, b, c] in &support {
            let [ax, bottom, az] = a;
            let [bx, top, bz] = c;
            if b != [ax, top, az]
                || top.saturating_sub(bottom) < 3100
                || !support.contains(&[a, c, [bx, bottom, bz]])
            {
                continue;
            }
            let start = Vec2::new(ax as f32, az as f32) * 0.001;
            let end = Vec2::new(bx as f32, bz as f32) * 0.001;
            let len = start.distance(end);
            if len < 2.0 * MARGIN {
                continue;
            }
            let centre_y =
                (bottom as f32 * 0.001 + 3.13).min(top as f32 * 0.001 - HEIGHT * 0.5 - 0.09);
            walls.push(Self {
                start,
                along: (end - start) / len,
                len,
                centre_y,
            });
        }
        walls
    }

    fn fit(&self, point: Vec2, occupied: &[Vec2]) -> Option<(f32, Vec2)> {
        let distance = (point - self.start).dot(self.along);
        let preferred = distance.clamp(MARGIN, self.len - MARGIN);
        let mut best = None;
        for offset in [0., WIDTH + 0.2, -WIDTH - 0.2] {
            let along = (preferred + offset).clamp(MARGIN, self.len - MARGIN);
            let centre = self.start + self.along * along;
            let cost = point.distance_squared(centre);
            if cost > RANGE * RANGE
                || occupied
                    .iter()
                    .any(|entry| entry.distance_squared(centre) < (WIDTH + 0.08).powi(2))
            {
                continue;
            }
            if best.is_none_or(|(prev, _)| cost < prev) {
                best = Some((cost, centre));
            }
            if offset == 0.0 {
                break;
            }
        }
        best
    }
}

#[derive(Default)]
struct Batch {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
}

impl Batch {
    fn push(&mut self, board: &Board, uv: [[f32; 2]; 4]) {
        let outward = board.normal;
        let right = Vec3::Y.cross(outward);
        let horizontal = right * (WIDTH * 0.5);
        let vertical = Vec3::Y * (HEIGHT * 0.5);
        let offsets = [
            -horizontal - vertical,
            horizontal - vertical,
            horizontal + vertical,
            -horizontal + vertical,
        ];
        let vertices: [Vec3; 8] = std::array::from_fn(|i| {
            board.front + offsets[i % 4] - outward * if i < 4 { 0.0 } else { DEPTH + 0.003 }
        });
        for (face, corners) in FACES.into_iter().enumerate() {
            let points = corners.map(|corner| vertices[corner]);
            let normal = (points[1] - points[0])
                .cross(points[2] - points[0])
                .normalize_or_zero();
            for index in [0, 1, 2, 0, 2, 3] {
                self.positions.push(points[index].to_array());
                self.normals.push(normal.to_array());
                self.uv.push(if face == 0 { uv[index] } else { uv[0] });
            }
        }
    }

    fn finish(self) -> Option<Mesh> {
        if self.positions.is_empty() {
            return None;
        }
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD,
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, self.positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.uv);
        Some(mesh)
    }
}

struct Board {
    slot: usize,
    front: Vec3,
    normal: Vec3,
}

fn placements(tile: &Tile, shops: &[Site]) -> Vec<Board> {
    let walls = Wall::collect(tile);
    let mut boards = Vec::new();
    let mut occupied = Vec::new();
    for shop in shops {
        let nearest = walls
            .iter()
            .filter_map(|wall| {
                wall.fit(shop.local, &occupied)
                    .map(|(cost, centre)| (cost, centre, wall))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, centre, wall)) = nearest {
            occupied.push(centre);
            let normal = Vec3::new(wall.along.y, 0., -wall.along.x);
            boards.push(Board {
                slot: shop.slot,
                front: Vec3::new(centre.x, wall.centre_y, centre.y) + DEPTH * normal,
                normal,
            });
        }
    }
    boards
}

pub(super) fn mesh(tile: &Tile, shops: &[Site], grid: &Grid) -> Option<Mesh> {
    let mut batch = Batch::default();
    for board in placements(tile, shops) {
        batch.push(&board, grid.uv(board.slot));
    }
    batch.finish()
}
