//! Draw the open sea beyond the immutable terrain tiles.

mod coverage;
mod seabed;

use super::finish::MapSurfaceMaterials;
use bevy::{
    asset::RenderAssetUsages,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use oren_mapgen::{chunks::ChunkId, material::MapMaterial, storage::MapStorage};
use std::{collections::BTreeSet, io};

pub(super) fn install(
    world: &mut World,
    storage: &MapStorage,
    materials: &mut MapSurfaceMaterials,
) -> io::Result<()> {
    let tiles = storage.index().tiles.iter().map(|entry| [entry.x, entry.z]);
    let catalog: BTreeSet<_> = tiles.collect();
    let patches = coverage::exterior(catalog.iter().copied());
    if patches.is_empty() {
        return Ok(());
    }
    let water = mesh(&patches)?;
    let bed = seabed::mesh(&patches, &catalog)?;
    let mut assets = world
        .get_resource_mut::<Assets<StandardMaterial>>()
        .ok_or_else(|| io::Error::other("Отсутствуют материалы дальнего моря"))?;
    let water_material = materials.for_chunk(MapMaterial::Water, None, &mut assets);
    let bed_material = materials.for_chunk(MapMaterial::Terrain, None, &mut assets);
    let mut meshes = world
        .get_resource_mut::<Assets<Mesh>>()
        .ok_or_else(|| io::Error::other("Отсутствуют меши дальнего моря"))?;
    let water = meshes.add(water);
    let bed = meshes.add(bed);
    // The opaque depth pass sees the same bed under both sides of the water
    // join. Neither entity participates in authoritative map collision.
    let bed = world
        .spawn((
            Mesh3d(bed),
            MeshMaterial3d(bed_material),
            Transform::IDENTITY,
            NotShadowCaster,
        ))
        .id();
    world.spawn((
        Mesh3d(water),
        MeshMaterial3d(water_material),
        super::ripples::Sheet,
        Transform::IDENTITY,
        NotShadowCaster,
        ChildOf(bed),
    ));
    Ok(())
}

fn mesh(patches: &[coverage::Patch]) -> io::Result<Mesh> {
    let mut positions = Vec::with_capacity(patches.len() * 4);
    let mut indices = Vec::with_capacity(patches.len() * 6);
    for patch in patches {
        let base = u32::try_from(positions.len())
            .map_err(|_| io::Error::other("Переполнены вершины дальнего моря"))?;
        positions.extend(corners(patch));
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    let mut water = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    super::ripples::surface(&mut water, &positions);
    Ok(water
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(indices)))
}

fn corners(patch: &coverage::Patch) -> [[f32; 3]; 4] {
    // A border is an integer multiple of 256 m. The matching streamed tile
    // corners reach the identical world-space coordinates by origin plus 256.
    let [width_mm, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let metres = |tiles: i64| ((tiles * width_mm) as f64 / 1000.0) as f32;
    let [left, right] = [patch.x.start, patch.x.end].map(metres);
    let [north, south] = [patch.z.start, patch.z.end].map(metres);
    [
        [left, 0.0, north],
        [left, 0.0, south],
        [right, 0.0, south],
        [right, 0.0, north],
    ]
}
