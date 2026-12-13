//! Convert one verified visual LOD without global-coordinate rounding or GPU work.

mod passage_floor;
mod submerged;

use crate::surface_textures::{GRAIN_TILE_METRES, GRASS_TILE_METRES};
use oren_mapgen::{
    chunks::ChunkId,
    material::{MapMaterial, PAVING_STONES_ROAD},
    streaming::Level,
    tile_data::{Tile, passage_finish::asphalt_mask},
    tile_mesh::WorldVertex,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

pub(super) struct Geometry {
    pub origin: [f32; 3],
    pub materials: Vec<(MapMaterial, SurfaceMesh)>,
    pub pavers: Option<SurfaceMesh>,
}

#[derive(Default)]
pub(super) struct SurfaceMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

pub(super) fn ground_texture_uvs(
    id: ChunkId,
    kind: MapMaterial,
    positions: &[[f32; 3]],
) -> Option<Vec<[f32; 2]>> {
    let repeat_metres = f64::from(match kind {
        MapMaterial::Road | MapMaterial::Sidewalk => GRAIN_TILE_METRES,
        MapMaterial::Green => GRASS_TILE_METRES,
        _ => return None,
    });
    let [east, south] = id.origin_mm().map(|coordinate| coordinate as f64 / 1_000.0);
    // Repeating texels are tied to metric world X/Z. Adjacent chunks, signed
    // origins and every LOD address the same phase at shared edges.
    Some(
        positions
            .iter()
            .map(|&[x, _, z]| {
                [
                    ((east + f64::from(x)) / repeat_metres) as f32,
                    ((south + f64::from(z)) / repeat_metres) as f32,
                ]
            })
            .collect(),
    )
}

#[derive(Default)]
struct SurfaceBuilder {
    mesh: SurfaceMesh,
    vertices: BTreeMap<(WorldVertex, [u32; 3]), u32>,
    triangles: BTreeSet<[WorldVertex; 3]>,
}

impl SurfaceBuilder {
    fn add(&mut self, triangle: [WorldVertex; 3]) -> io::Result<()> {
        let Some(normal) = normal(triangle) else {
            return Ok(());
        };
        let mut key = triangle;
        key.sort_unstable();
        if !self.triangles.insert(key) {
            return Ok(());
        }

        for point in triangle {
            let normal_bits = normal.map(f32::to_bits);
            let index = match self.vertices.entry((point, normal_bits)) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let index = u32::try_from(self.mesh.positions.len())
                        .map_err(|_| io::Error::other("Переполнены вершины меша карты"))?;
                    entry.insert(index);
                    self.mesh
                        .positions
                        .push(point.map(|axis| metres(i64::from(axis))));
                    self.mesh.normals.push(normal);
                    index
                }
            };
            self.mesh.indices.push(index);
        }
        Ok(())
    }

    fn add_cut(&mut self, triangle: passage_floor::RenderFace, normal: [f32; 3]) -> io::Result<()> {
        for point in triangle {
            let index = u32::try_from(self.mesh.positions.len())
                .map_err(|_| io::Error::other("Переполнены вершины пола прохода"))?;
            self.mesh
                .positions
                .push(point.map(|mm| (mm / 1000.0) as f32));
            self.mesh.normals.push(normal);
            self.mesh.indices.push(index);
        }
        Ok(())
    }
}

pub(super) fn prepare(tile: &Tile, level: Level) -> io::Result<Geometry> {
    let [x, z] = tile.id.origin_mm();
    let mut groups: BTreeMap<u16, SurfaceBuilder> = BTreeMap::new();
    let floor = asphalt_mask(tile).map(passage_floor::Floor::new);
    let facets = &tile.lods[lod_index(level)];
    for facet in facets {
        if let Some(floor) = &floor
            && matches!(
                MapMaterial::try_from(facet.material),
                Ok(MapMaterial::Terrain | MapMaterial::Green)
            )
            && let Some(split) = floor.partition(facet.triangle)
            && let Some(normal) = normal(facet.triangle)
        {
            let ground = groups.entry(facet.material).or_default();
            for triangle in split.ground {
                ground.add_cut(triangle, normal)?;
            }
            let asphalt = groups.entry(MapMaterial::Road as u16).or_default();
            for triangle in split.asphalt {
                asphalt.add_cut(triangle, normal)?;
            }
            continue;
        }
        groups
            .entry(facet.material)
            .or_default()
            .add(facet.triangle)?;
    }
    if floor.is_none() {
        submerged::apply(facets, &mut groups);
    }
    let pavers = groups
        .remove(&PAVING_STONES_ROAD)
        .map(|group| group.mesh)
        .filter(|mesh| !mesh.indices.is_empty());
    let materials = groups
        .into_iter()
        .filter(|(_, group)| !group.mesh.indices.is_empty())
        .map(|(material, group)| {
            let kind = MapMaterial::try_from(material)
                .map_err(|id| io::Error::other(format!("Неизвестный материал карты {id}")))?;
            Ok((kind, group.mesh))
        })
        .collect::<io::Result<_>>()?;
    Ok(Geometry {
        origin: [metres(x), 0.0, metres(z)],
        materials,
        pavers,
    })
}

pub(super) fn lod_index(level: Level) -> usize {
    match level {
        Level::Near => 0,
        Level::Medium => 1,
        Level::Far => 2,
    }
}

fn metres(mm: i64) -> f32 {
    (mm as f64 / 1000.0) as f32
}

fn normal(triangle: [WorldVertex; 3]) -> Option<[f32; 3]> {
    unit_normal(normal_area(triangle))
}

fn normal_area([a, b, c]: [WorldVertex; 3]) -> [f64; 3] {
    let [ab, ac]: [[f64; 3]; 2] =
        [b, c].map(|v| std::array::from_fn(|axis| f64::from(v[axis]) - f64::from(a[axis])));
    [
        ab[1] * ac[2] - ab[2] * ac[1],
        ab[2] * ac[0] - ab[0] * ac[2],
        ab[0] * ac[1] - ab[1] * ac[0],
    ]
}

fn unit_normal(n: [f64; 3]) -> Option<[f32; 3]> {
    let length = n.iter().map(|axis| axis * axis).sum::<f64>().sqrt();
    (length > 0.0).then(|| {
        n.map(|axis| {
            if axis == 0.0 {
                0.0
            } else {
                (axis / length) as f32
            }
        })
    })
}
