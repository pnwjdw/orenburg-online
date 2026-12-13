//! Load a verified near-map tile as one static physics bundle.

use avian3d::prelude::{Collider, Position, RigidBody, TrimeshFlags};
use bevy_ecs::{bundle::Bundle, component::Component};
use bevy_math::Vec3;
use oren_mapgen::{chunks::ChunkId, storage::MapStorage, tile_data::Tile, tile_mesh::WorldVertex};
use std::{collections::BTreeMap, io};

mod camera;
pub use camera::TileCameraCollision;
pub(crate) mod runtime;
mod stream;
pub use stream::CollisionStream;

mod drive_faces;
pub(crate) use drive_faces::{MapTerrain, drive_profile};

/// A static tile collider with local geometry and the exact signed tile origin.
#[derive(Bundle)]
pub struct MapTileCollision {
    body: RigidBody,
    map_terrain: MapTerrain,
    position: Position,
    collider: Collider,
}

/// Load and verify one near tile before preparing its CPU collision mesh.
///
/// Empty collision sections need no entity. Missing or mismatched tiles and
/// invalid physical geometry return errors to the caller.
pub fn load_tile_collision(
    storage: &MapStorage,
    id: ChunkId,
) -> io::Result<Option<MapTileCollision>> {
    prepare_tile_collision(&storage.load_tile(id)?)
}

pub(crate) fn prepare_tile_collision(tile: &Tile) -> io::Result<Option<MapTileCollision>> {
    let Some(collider) = build_collision(tile.id, &tile.collision)? else {
        return Ok(None);
    };
    let map_terrain = MapTerrain::from_verified_mesh(&collider, &tile.lods[0])?;
    Ok(Some(MapTileCollision {
        body: RigidBody::Static,
        map_terrain,
        position: Position(to_world_origin(tile.id)),
        collider,
    }))
}

/// Marks the static trunk colliders of a tile's trees (bullets answer wood).
#[derive(Component)]
pub(crate) struct MapTrunks;

/// Tree trunks of one tile as a single compound static collider.
#[derive(Bundle)]
pub struct MapTrunkCollision {
    marker: MapTrunks,
    body: RigidBody,
    position: Position,
    collider: Collider,
}

/// Trunk radius and height of a city tree, metres.
const TRUNK_RADIUS_M: f32 = 0.2;
const TRUNK_HEIGHT_M: f32 = 3.0;

/// Trunk bases of every tree the client draws on this tile: mapped trees,
/// the generated woodland and yard, park and verge trees (same rules).
pub(crate) fn trunk_bases(tile: &Tile) -> Vec<WorldVertex> {
    use oren_mapgen::tile_data::{
        TREE_OSM, TREE_WOODLAND, ZAAURALNAYA_GROVE_OSM_RELATION, dry_tree_support, urban_trees,
    };
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let width = i32::try_from(width).unwrap_or(256_000);
    let mut bases = Vec::new();
    for placement in &tile.objects {
        let [x, y, z] = placement.point;
        if !(0..width).contains(&x) || !(0..width).contains(&z) {
            continue;
        }
        match (placement.kind, placement.osm_id) {
            (TREE_OSM, id) if id > 0 => {
                if let Some(ground) = dry_tree_support(tile, [x, z]) {
                    bases.push([x, ground, z]);
                }
            }
            (TREE_WOODLAND, ZAAURALNAYA_GROVE_OSM_RELATION) if y > 0 => bases.push([x, y, z]),
            _ => {}
        }
    }
    bases.sort_unstable();
    bases.dedup();
    bases.extend(urban_trees(tile, width).into_iter().map(|tree| tree.base));
    bases
}

/// Static trunk colliders for a tile, or `None` without trees.
pub(crate) fn prepare_trunks(tile: &Tile) -> Option<MapTrunkCollision> {
    let parts: Vec<_> = trunk_bases(tile)
        .into_iter()
        .map(|base| {
            (
                vertex_metres(base) + Vec3::Y * (TRUNK_HEIGHT_M * 0.5),
                bevy_math::Quat::IDENTITY,
                Collider::cylinder(TRUNK_RADIUS_M, TRUNK_HEIGHT_M),
            )
        })
        .collect();
    (!parts.is_empty()).then(|| MapTrunkCollision {
        marker: MapTrunks,
        body: RigidBody::Static,
        position: Position(to_world_origin(tile.id)),
        collider: Collider::compound(parts),
    })
}

fn build_collision(id: ChunkId, triangles: &[[WorldVertex; 3]]) -> io::Result<Option<Collider>> {
    if triangles.is_empty() {
        return Ok(None);
    }
    let mut index_by_position = BTreeMap::new();
    let mut vertices = Vec::new();
    let mut indices = Vec::with_capacity(triangles.len());
    for &[a, b, c] in triangles {
        let [a_m, b_m, c_m] = [a, b, c].map(vertex_metres);
        if collinear(a, b, c) || (b_m - a_m).cross(c_m - a_m) == Vec3::ZERO {
            return Err(invalid(id, "Вырожденный треугольник коллизии"));
        }
        let mut corners = [0; 3];
        for (corner, (position, metres)) in corners.iter_mut().zip([(a, a_m), (b, b_m), (c, c_m)]) {
            *corner = match index_by_position.entry(position) {
                std::collections::btree_map::Entry::Occupied(found) => *found.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let index = u32::try_from(vertices.len())
                        .map_err(|_| invalid(id, "Переполнен буфер вершин коллизии"))?;
                    vertices.push(metres);
                    *entry.insert(index)
                }
            };
        }
        indices.push(corners);
    }
    let collider =
        Collider::try_trimesh_with_config(vertices, indices, TrimeshFlags::FIX_INTERNAL_EDGES)
            .map_err(|error| invalid(id, &format!("Avian отклонил коллизию: {error:?}")))?;
    Ok(Some(collider))
}

fn collinear(a: WorldVertex, b: WorldVertex, c: WorldVertex) -> bool {
    let [ab, ac]: [[i128; 3]; 2] =
        [b, c].map(|end| std::array::from_fn(|axis| i128::from(end[axis]) - i128::from(a[axis])));
    [(0, 1), (1, 2), (2, 0)]
        .into_iter()
        .all(|(i, j)| ab[i] * ac[j] == ab[j] * ac[i])
}

fn vertex_metres(point: WorldVertex) -> Vec3 {
    Vec3::from_array(point.map(|axis| (f64::from(axis) * 0.001) as f32))
}

fn to_world_origin(id: ChunkId) -> Vec3 {
    let [x, z] = id.origin_mm().map(|axis| (axis as f64 * 0.001) as f32);
    Vec3::new(x, 0.0, z)
}

fn invalid(id: ChunkId, reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{id:?}: {reason}"))
}
