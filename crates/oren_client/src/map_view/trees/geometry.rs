//! Shared broadleaf foliage and forked wood meshes, in metres relative to the source root.

use super::foliage;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Detail {
    Near,
    Medium,
}

impl Detail {
    pub(super) fn index(self) -> usize {
        match self {
            Self::Near => 0,
            Self::Medium => 1,
        }
    }

    fn resolution(self) -> (usize, usize, usize) {
        match self {
            Self::Near => (10, 5, 8),
            Self::Medium => (7, 3, 5),
        }
    }
}

#[derive(Clone, Copy)]
struct Lobe {
    center: Vec3,
    extent: Vec3,
}

struct Layout {
    lean: Vec3,
    lobes: [Lobe; 5],
}

fn layout(form: usize) -> Layout {
    let lean = if form == 0 {
        Vec3::new(0.32, 0.0, -0.16)
    } else {
        Vec3::new(-0.25, 0.0, -0.24)
    };
    let lobes = [
        ([0.14, 5.28, 0.12], [1.33, 1.58, 1.27]),
        ([-0.93, 4.57, -0.37], [1.34, 1.16, 1.16]),
        ([0.86, 4.40, 0.48], [1.35, 1.16, 1.29]),
        ([-0.44, 4.70, 0.95], [1.02, 1.24, 1.18]),
        ([0.43, 4.94, -0.98], [1.11, 1.33, 1.04]),
    ]
    .map(|(center, extent)| Lobe {
        center: Vec3::from_array(center),
        extent: Vec3::from_array(extent),
    });
    let lobes = if form == 0 {
        lobes
    } else {
        lobes.map(|lobe| Lobe {
            center: Vec3::new(
                -lobe.center.x * 0.90,
                lobe.center.y * 1.04,
                lobe.center.z * 0.83,
            ),
            extent: lobe.extent * Vec3::new(0.94, 1.07, 1.02),
        })
    };
    Layout { lean, lobes }
}

pub(super) fn meshes(detail: Detail, form: usize, atlas_available: bool) -> (Mesh, Mesh) {
    let (wood, leaves) = geometry(detail, form, atlas_available);
    (wood.mesh(), leaves.mesh())
}

/// Applied once by the tile worker before merging. Variants survive LOD changes
/// without individual materials, textures or per-frame CPU mesh access.
pub(super) fn vary_tint(crown: &mut Mesh, seed: u32) {
    let Some(bevy::mesh::VertexAttributeValues::Float32x4(colors)) =
        crown.attribute_mut(Mesh::ATTRIBUTE_COLOR)
    else {
        return;
    };
    let tone = match (seed >> 17) & 3 {
        0 => [0.76, 0.82, 1.02],
        1 => [0.90, 1.04, 0.91],
        2 => [1.16, 1.00, 0.74],
        _ => [1.03, 0.87, 0.80],
    };
    for [r, g, b, _] in colors {
        *r *= tone[0];
        *g *= tone[1];
        *b *= tone[2];
    }
}

fn geometry(detail: Detail, form: usize, atlas_available: bool) -> (Surface, Surface) {
    let profile = layout(form);
    let (mut longitude, mut rings, sides) = detail.resolution();
    let textured = atlas_available && detail == Detail::Near;
    if textured {
        [longitude, rings] = [7, 3];
    }
    let mut wood = Surface::default();
    let mut leaves = Surface::default();
    let trunk = |height: f32| Vec3::Y * height + profile.lean * (height.max(0.0) / 5.5).powi(2);
    let radii = [
        (-0.13, 0.23),
        (1.64, 0.18),
        (2.85, 0.127),
        (4.16, 0.083),
        (5.6, 0.045),
    ];
    wood.tube(&radii.map(|(y, radius)| (trunk(y), radius)), sides);
    for (index, lobe) in profile.lobes.into_iter().enumerate() {
        if index != 0 {
            let start = trunk(2.23 + index as f32 * 0.24);
            let end = lobe.center - Vec3::Y * 0.42;
            let bend = start.lerp(end, 0.53) + Vec3::Y * 0.20;
            wood.tube(&[(start, 0.116), (bend, 0.071), (end, 0.035)], sides);
        }
        let seed = (index + form * 5) as f32 * 1.93;
        if textured {
            leaves.lobe(
                Lobe {
                    extent: lobe.extent * 0.66,
                    ..lobe
                },
                longitude,
                rings,
                seed,
                true,
            );
            leaves.sprigs(lobe, seed);
        } else {
            leaves.lobe(lobe, longitude, rings, seed, false);
        }
    }
    (wood, leaves)
}

#[derive(Default)]
struct Surface {
    points: Vec<Vec3>,
    colors: Vec<[f32; 4]>,
    uv: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl Surface {
    fn point(&mut self, position: Vec3) -> u32 {
        let index = self.points.len() as u32;
        self.points.push(position);
        index
    }

    fn triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend([a, b, c]);
    }

    fn tube(&mut self, path: &[(Vec3, f32)], sides: usize) {
        let start = path[0].0;
        let end = path[path.len() - 1].0;
        let axis = (end - start).normalize();
        let right = axis.cross(Vec3::Z).normalize();
        let back = axis.cross(right);
        let base = self.points.len() as u32;
        for &(center, radius) in path {
            for side in 0..sides {
                let (sin, cos) = angle(side, sides).sin_cos();
                self.point(center + radius * (cos * right + sin * back));
            }
        }
        for row in 0..path.len() - 1 {
            for side in 0..sides {
                let at = |row, column| base + (row * sides + column) as u32;
                let next = (side + 1) % sides;
                let [a, b, c, d] = [
                    at(row, side),
                    at(row, next),
                    at(row + 1, side),
                    at(row + 1, next),
                ];
                self.triangle(a, b, c);
                self.triangle(b, d, c);
            }
        }
        let bottom = self.point(start);
        let top = self.point(end);
        let last = base + ((path.len() - 1) * sides) as u32;
        for side in 0..sides {
            let next = ((side + 1) % sides) as u32;
            let here = side as u32;
            self.triangle(bottom, base + next, base + here);
            self.triangle(top, last + here, last + next);
        }
    }

    fn lobe(&mut self, lobe: Lobe, longitude: usize, rings: usize, seed: f32, textured: bool) {
        let mut leaf = |direction: Vec3| {
            let detail = (direction.dot(Vec3::new(4.3, 3.1, -4.9)) + seed).sin()
                * (direction.dot(Vec3::new(7.5, -5.6, 4.1)) - seed).cos();
            let lobed = 1.0
                + 0.100 * (direction.dot(Vec3::new(3.4, 5.7, 2.6)) + seed).sin()
                + 0.043 * detail;
            let index = self.point(lobe.center + direction * lobe.extent * lobed);
            let warmth = 0.89 + 0.11 * direction.y + 0.05 * detail;
            let tint = 0.96 + 0.095 * seed.cos();
            self.colors
                .push([warmth * tint, warmth, warmth * (1.86 - tint), 1.0]);
            if textured {
                self.uv.push(foliage::uv(
                    false,
                    [
                        0.5 + direction.x * 0.42 + direction.z * 0.06,
                        0.5 - direction.y * 0.48,
                    ],
                ));
            }
            index
        };
        let top = leaf(Vec3::Y);
        for i in 1..=rings {
            let (sin, cos) = (std::f32::consts::PI * i as f32 / (rings + 1) as f32).sin_cos();
            for step in 0..longitude {
                let (az_sin, az_cos) = (angle(step, longitude) + seed).sin_cos();
                leaf(Vec3::new(sin * az_cos, cos, sin * az_sin));
            }
        }
        let bottom = leaf(Vec3::NEG_Y);
        let at = |row, side| top + 1 + (row * longitude + side) as u32;
        for side in 0..longitude {
            let next = (side + 1) % longitude;
            self.triangle(top, at(0, next), at(0, side));
            self.triangle(bottom, at(rings - 1, side), at(rings - 1, next));
            for row in 0..rings - 1 {
                let [a, b, c, d] = [
                    at(row, side),
                    at(row, next),
                    at(row + 1, side),
                    at(row + 1, next),
                ];
                self.triangle(a, b, c);
                self.triangle(b, d, c);
            }
        }
    }

    fn sprigs(&mut self, lobe: Lobe, seed: f32) {
        const CARDS: usize = 24;
        const GOLDEN_ANGLE: f32 = 2.399_963;
        for i in 0..CARDS {
            let progress = (i as f32 + 0.5) / CARDS as f32;
            let y = 1.0 - 2.0 * progress;
            let radius = (1.0 - y * y).sqrt();
            let phase = i as f32 * GOLDEN_ANGLE + seed;
            let (sin, cos) = phase.sin_cos();
            let dir = Vec3::new(radius * cos, y, radius * sin);
            let center = lobe.center + dir * lobe.extent * (0.79 + 0.06 * (phase * 2.1).sin());
            let right = Vec3::Y.cross(dir).normalize_or(Vec3::X);
            let up = dir.cross(right);
            let (roll_sin, roll_cos) = (phase + seed * 0.11).sin_cos();
            let along = right * roll_cos + up * roll_sin;
            let (tilt_sin, tilt_cos) = (0.28 * (phase * 1.7).sin()).sin_cos();
            let across = dir.cross(along) * tilt_cos + dir * tilt_sin;
            // Bound the entire card, including invisible edges, within the same
            // clearance envelope used by the measured woodland map generation.
            let room = (2.95 - center.x.hypot(center.z)).min(center.y - 2.54) * 0.68;
            let u = along * (0.51 + 0.13 * cos).min(room);
            let v = across * (0.71 + 0.15 * sin).min(room);
            let base = self.points.len() as u32;
            let brightness = 0.94 + 0.12 * dir.y + 0.10 * (phase * 3.7).sin();
            let tip = 0.11 * sin;
            for (p, texel) in [
                (center - u - v, [0.0, 1.0]),
                (center + u - v, [1.0, 1.0]),
                (center + u + v, [1.0, 0.0]),
                (center - u + v, [0.0, 0.0]),
            ] {
                self.point(p);
                self.colors.push([
                    brightness * (1.0 + tip),
                    brightness,
                    brightness * (0.92 - tip),
                    1.0,
                ]);
                self.uv.push(foliage::uv(true, texel));
            }
            self.triangle(base, base + 1, base + 2);
            self.triangle(base, base + 2, base + 3);
        }
    }

    fn mesh(self) -> Mesh {
        let mut normals = vec![Vec3::ZERO; self.points.len()];
        for &[a, b, c] in self.indices.as_chunks::<3>().0 {
            let [a, b, c] = [a as usize, b as usize, c as usize];
            let normal = (self.points[b] - self.points[a]).cross(self.points[c] - self.points[a]);
            for index in [a, b, c] {
                normals[index] += normal;
            }
        }
        let normals: Vec<_> = normals
            .into_iter()
            .map(|normal| normal.normalize_or(Vec3::Y).to_array())
            .collect();
        let positions: Vec<_> = self.points.iter().map(|p| p.to_array()).collect();
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(self.indices));
        if !self.colors.is_empty() {
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, self.colors);
        }
        if !self.uv.is_empty() {
            mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.uv);
        }
        mesh
    }
}

fn angle(step: usize, sides: usize) -> f32 {
    std::f32::consts::TAU * step as f32 / sides as f32
}
