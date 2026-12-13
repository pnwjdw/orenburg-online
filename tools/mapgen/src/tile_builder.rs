//! Partition generated geometry, collisions and symbols into portable map tiles.

use crate::{
    chunks::{CHUNK_MM, ChunkId, PointMm},
    material::MapMaterial,
    terrain_mesh::{TerrainLevels, water},
    tile_data::{Facet, Placement, Tile},
    tile_mesh::{WorldVertex, clip_triangle},
};
use std::{collections::BTreeMap, io};

/// A deterministic set of generated map tiles.
#[derive(Default)]
pub struct Tiles(BTreeMap<ChunkId, Tile>);

impl Tiles {
    /// Install a terrain grid with the same tile edge at each level.
    pub fn terrain(
        &mut self,
        id: ChunkId,
        levels: TerrainLevels,
        material: impl FnMut([WorldVertex; 3]) -> MapMaterial,
    ) -> io::Result<()> {
        self.terrain_refined(id, levels, None, material)
    }

    /// Install a dry refinement while emitting water from the original terrain.
    pub(crate) fn terrain_refined(
        &mut self,
        id: ChunkId,
        levels: TerrainLevels,
        original: Option<TerrainLevels>,
        mut material: impl FnMut([WorldVertex; 3]) -> MapMaterial,
    ) -> io::Result<()> {
        let tile = self.tile(id);
        for (index, level) in levels.into_iter().enumerate() {
            let vertices = |[a, b, c]: [WorldVertex; 3]| {
                Ok::<_, io::Error>([to_local(id, a)?, to_local(id, b)?, to_local(id, c)?])
            };
            let wet_facet = |triangle| {
                Ok::<_, io::Error>(Facet {
                    material: MapMaterial::Water as u16,
                    triangle: vertices(triangle)?,
                })
            };
            for triangle in level {
                let local = vertices(triangle)?;
                tile.lods[index].push(Facet {
                    material: material(triangle) as u16,
                    triangle: local,
                });
                if index == 0 {
                    tile.collision.push(local);
                }
                if original.is_none() {
                    for wet in water(triangle) {
                        tile.lods[index].push(wet_facet(wet)?);
                    }
                }
            }
            if let Some(original) = &original {
                for wet in original[index].iter().copied().flat_map(water) {
                    tile.lods[index].push(wet_facet(wet)?);
                }
            }
        }
        Ok(())
    }

    /// Insert one source triangle into the chosen render levels and collision mesh.
    pub fn triangle(
        &mut self,
        triangle: [WorldVertex; 3],
        material: u16,
        levels: [bool; 3],
        collision: bool,
    ) -> io::Result<()> {
        if !levels.contains(&true) && !collision {
            return Ok(());
        }
        let points = triangle.map(|vertex| PointMm {
            x: vertex[0],
            z: vertex[2],
        });
        for id in span(&points) {
            for clipped in clip_triangle(id, triangle) {
                let [a, b, c] = clipped;
                let local = [to_local(id, a)?, to_local(id, b)?, to_local(id, c)?];
                let tile = self.tile(id);
                for (level, include) in levels.into_iter().enumerate() {
                    if include {
                        tile.lods[level].push(Facet {
                            material,
                            triangle: local,
                        });
                    }
                }
                if collision {
                    tile.collision.push(local);
                }
            }
        }
        Ok(())
    }

    /// Split a minimap edge across its covered tiles.
    pub fn minimap_edge(&mut self, edge: [PointMm; 2]) -> io::Result<()> {
        for id in span(&edge) {
            if let Some([a, b]) = id.clip_edge(edge[0], edge[1])
                && a != b
            {
                let [ax, _, az] = to_local(id, [a.x, 0, a.z])?;
                let [bx, _, bz] = to_local(id, [b.x, 0, b.z])?;
                self.tile(id).minimap_lines.push([[ax, az], [bx, bz]]);
            }
        }
        Ok(())
    }

    /// Assign a mapped object to one tile, even when it lies exactly on a seam.
    pub fn object(&mut self, mut placement: Placement) -> io::Result<()> {
        let [x, _, z] = placement.point;
        let id = ChunkId::containing(PointMm { x, z });
        placement.point = to_local(id, placement.point)?;
        self.tile(id).objects.push(placement);
        Ok(())
    }

    pub(crate) fn existing(&self, id: ChunkId) -> Option<&Tile> {
        self.0.get(&id)
    }

    /// Finish with tiles sorted by their signed world coordinates.
    pub fn into_tiles(self) -> Vec<Tile> {
        self.0.into_values().collect()
    }

    fn tile(&mut self, id: ChunkId) -> &mut Tile {
        self.0.entry(id).or_insert_with(|| Tile {
            id,
            lods: [Vec::new(), Vec::new(), Vec::new()],
            collision: Vec::new(),
            objects: Vec::new(),
            minimap_lines: Vec::new(),
        })
    }
}

fn span(points: &[PointMm]) -> impl Iterator<Item = ChunkId> {
    let mut positions = points.iter().map(|&point| ChunkId::containing(point));
    let first = positions.next().unwrap_or(ChunkId { x: 0, z: 0 });
    let (min, max) = positions.fold((first, first), |(min, max), item| {
        (
            ChunkId {
                x: min.x.min(item.x),
                z: min.z.min(item.z),
            },
            ChunkId {
                x: max.x.max(item.x),
                z: max.z.max(item.z),
            },
        )
    });
    (min.x..=max.x).flat_map(move |x| (min.z..=max.z).map(move |z| ChunkId { x, z }))
}

fn to_local(id: ChunkId, point: WorldVertex) -> io::Result<WorldVertex> {
    let local = |position, index| {
        i32::try_from(i64::from(position) - i64::from(index) * CHUNK_MM)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Переполнена координата чанка"))
    };
    Ok([local(point[0], id.x)?, point[1], local(point[2], id.z)?])
}
