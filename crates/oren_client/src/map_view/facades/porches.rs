//! Residential front doors, one static mesh per active Near tile.
mod lighting;
use super::panels::PanelMesh;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
pub(in crate::map_view) use lighting::illuminate;
use oren_mapgen::{chunks::ChunkId, storage::MapStorage, streaming::Level};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};

type Door = (i64, i64, [i32; 3], [i32; 2]);
type Batch = (i32, i32, String, Vec<Door>);
const LIMIT: u64 = 8 * 1024 * 1024;
#[derive(Deserialize)]
struct Layer {
    version: u8,
    source_sha256: String,
    tiles: Vec<Batch>,
}

#[derive(Clone, Copy)]
pub(in crate::map_view) struct Site {
    base: Vec3,
    outward: Vec3,
    seed: u64,
}

impl Site {
    fn new((way, node, [x, y, z], [a, b]): Door) -> Option<Self> {
        let outward = Vec3::new(a as f32, 0., b as f32) * 1e-6;
        if way <= 0
            || node < 0
            || !(1200..=254800).contains(&x)
            || !(1200..=254800).contains(&z)
            || !(-500_000..=5_000_000).contains(&y)
            || (outward.length_squared() - 1.).abs() > 0.00001
        {
            return None;
        }
        Some(Self {
            base: Vec3::new(x as f32, y as f32, z as f32) * 0.001,
            outward: outward.normalize(),
            seed: (way as u64).wrapping_mul(2654435761) ^ (node as u64),
        })
    }

    fn right(self) -> Vec3 {
        Vec3::Y.cross(self.outward)
    }

    fn point(self, [x, y, z]: [f32; 3]) -> Vec3 {
        self.base + self.right() * x + Vec3::Y * y + self.outward * z
    }

    fn overlaps(self, panel: &[[f32; 3]]) -> bool {
        let side = self.right();
        let mut low = Vec2::splat(f32::INFINITY);
        let mut high = Vec2::splat(f32::NEG_INFINITY);
        for &p in panel {
            let d = Vec3::from_array(p) - self.base;
            if d.dot(self.outward).abs() > 0.055 {
                return false;
            }
            let point = Vec2::new(d.dot(side), d.y);
            low = low.min(point);
            high = high.max(point);
        }
        high.x >= -1.11 && low.x <= 1.11 && high.y > 0. && low.y < 2.82
    }
}

#[derive(Default)]
pub(in crate::map_view) struct Catalogue(BTreeMap<ChunkId, Vec<Site>>);

impl Catalogue {
    pub(in crate::map_view) fn load(root: Option<&Path>, map: Option<&MapStorage>) -> Self {
        match (root, map) {
            (Some(root), Some(map)) => Self::read(root, map).unwrap_or_else(|error| {
                tracing::warn!(%error,"Слой входов в жилые дома отклонён");
                Self::default()
            }),
            _ => Self::default(),
        }
    }

    fn read(root: &Path, map: &MapStorage) -> io::Result<Self> {
        let path = root.join("data/porches.ron");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let resolved = path.canonicalize()?;
        if !resolved.starts_with(root.canonicalize()?) || !resolved.is_file() {
            return Err(io::Error::other("Некорректный путь к слою жилых входов"));
        }
        let mut bytes = Vec::new();
        File::open(resolved)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::Error::other("Слишком большой список подъездов"));
        }
        let layer: Layer = ron::de::from_bytes(&bytes).map_err(io::Error::other)?;
        if layer.source_sha256 != map.index().source.sha256 || layer.version != 1 {
            return Err(io::Error::other(
                "Источник или версия слоя подъездов не совпадают",
            ));
        }
        let mut out = Self::default();
        for (x, z, sha, doors) in layer.tiles {
            let id = ChunkId { x, z };
            let tiles = &map.index().tiles;
            if !tiles
                .binary_search_by_key(&id, |e| e.id())
                .is_ok_and(|i| tiles[i].sha256 == sha)
            {
                continue;
            }
            if doors.len() > 256
                || doors.windows(2).any(|p| p[0] >= p[1])
                || out.0.contains_key(&id)
            {
                return Err(io::Error::other("Неверная группировка жилых входов"));
            }
            let sites = doors.into_iter().filter_map(Site::new).collect::<Vec<_>>();
            if !sites.is_empty() {
                out.0.insert(id, sites);
            }
        }
        Ok(out)
    }

    pub(in crate::map_view) fn sites(&self, id: ChunkId, level: Level) -> &[Site] {
        if level != Level::Near {
            return &[];
        }
        self.0.get(&id).map_or(&[], Vec::as_slice)
    }
}

pub(super) fn clear_openings(groups: &mut [PanelMesh; 2], sites: &[Site]) {
    if sites.is_empty() {
        return;
    }
    for group in groups {
        let mut next = 0;
        for i in (0..group.positions.len()).step_by(6) {
            if sites
                .iter()
                .any(|site| site.overlaps(&group.positions[i..i + 6]))
            {
                continue;
            }
            if i != next {
                group.positions.copy_within(i..i + 6, next);
                group.normals.copy_within(i..i + 6, next);
                group.uv.copy_within(i..i + 6, next);
            }
            next += 6;
        }
        group.positions.truncate(next);
        group.normals.truncate(next);
        group.uv.truncate(next);
    }
}

#[derive(Component)]
pub(in crate::map_view) struct Lenses(Vec<Vec3>);

#[derive(Default)]
struct BatchMesh {
    pos: Vec<[f32; 3]>,
    norm: Vec<[f32; 3]>,
    rgb: Vec<[f32; 4]>,
    uv: Vec<[f32; 2]>,
    idx: Vec<u32>,
}

impl BatchMesh {
    fn part(&mut self, site: Site, center: [f32; 3], size: [f32; 3], rgb: [u8; 3], lit: bool) {
        let half = Vec3::from_array(size) * 0.5;
        let axes = [site.right(), Vec3::Y, site.outward];
        let origin = site.point(center);
        let color = Color::srgb_u8(rgb[0], rgb[1], rgb[2])
            .to_linear()
            .to_f32_array();
        for axis in 0..3 {
            let b = (axis + 1) % 3;
            let c = (axis + 2) % 3;
            for sign in [-1., 1.] {
                let face = axes[axis] * sign;
                let start = self.pos.len() as u32;
                for [u, v] in [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]] {
                    self.pos.push(
                        (origin
                            + face * half[axis]
                            + axes[b] * half[b] * u * sign
                            + axes[c] * half[c] * v)
                            .to_array(),
                    );
                    self.norm.push(face.to_array());
                    let row = if axis == 1 && sign > 0. && center == CANOPY {
                        1
                    } else if axis == 1 && sign > 0. && center == STEP {
                        2
                    } else {
                        0
                    };
                    self.rgb.push(if row == 0 { color } else { [1.; 4] });
                    self.uv
                        .push([if lit { 0.75 } else { 0.25 }, (row as f32 + 0.5) / 3.]);
                }
                self.idx
                    .extend([start, start + 1, start + 2, start, start + 2, start + 3]);
            }
        }
    }
    fn porch(&mut self, s: Site) {
        let door = [
            [60, 86, 87],
            [85, 70, 62],
            [73, 84, 102],
            [84, 95, 83],
            [103, 74, 67],
        ][s.seed as usize % 5];
        let steel = [52, 57, 62];
        let cast = [143, 139, 130];
        let grip = [172, 169, 157];
        let mut part = |p, size, color| self.part(s, p, size, color, false);
        part([0., 1.09, 0.023], [1.39, 2.25, 0.055], steel);
        part([0., 1.065, 0.061], [1.24, 2.12, 0.035], door);
        part([0.38, 1.065, 0.084], [0.021, 2.12, 0.015], steel);
        part(STEP, [1.53, 0.10, 0.26], cast);
        part([0.26, 1.10, 0.119], [0.035, 0.30, 0.037], grip);
        for y in [0.96, 1.24] {
            part([0.26, y, 0.096], [0.035, 0.030, 0.055], grip);
        }
        part([-0.40, 2.025, 0.115], [0.28, 0.105, 0.084], steel);
        part([-0.24, 2.10, 0.121], [0.28, 0.027, 0.032], grip);
        part([0.79, 1.40, 0.028], [0.174, 0.315, 0.06], steel);
        part([0.79, 1.48, 0.063], [0.106, 0.05, 0.012], [134, 171, 135]);
        for y in [1.32, 1.36, 1.40] {
            part([0.79, y, 0.065], [0.104, 0.015, 0.016], grip);
        }
        for x in [-0.91, 0.91] {
            part([x, 2.46, 0.315], [0.067, 0.105, 0.62], steel);
        }
        part([0., 2.60, 0.547], [2.12, 0.18, 1.11], cast);
        part(CANOPY, [2.18, 0.036, 1.16], steel);
        part([0., 2.458, 0.37], [0.47, 0.10, 0.178], steel);
        self.part(
            s,
            [0., 2.396, 0.37],
            [0.401, 0.04, 0.141],
            [220, 211, 182],
            true,
        );
    }
}

pub(in crate::map_view) fn prepare(sites: &[Site]) -> Option<(Mesh, Lenses)> {
    if sites.is_empty() {
        return None;
    }
    let mut buffer = BatchMesh::default();
    let mut lenses = Vec::with_capacity(sites.len());
    for &site in sites {
        buffer.porch(site);
        lenses.push(site.point([0., 2.30, 0.39]));
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, buffer.pos);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, buffer.norm);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, buffer.rgb);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, buffer.uv);
    mesh.insert_indices(Indices::U32(buffer.idx));
    Some((mesh, Lenses(lenses)))
}

const STEP: [f32; 3] = [0., 0.033, 0.12];
const CANOPY: [f32; 3] = [0., 2.70, 0.55];
