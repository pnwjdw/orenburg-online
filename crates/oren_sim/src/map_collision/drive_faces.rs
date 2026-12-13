//! Authored surface classes of triangles in a verified Avian collision mesh.

use avian3d::{
    parry::query::Ray,
    prelude::{Collider, Position, Rotation},
};
use bevy_ecs::component::Component;
use bevy_math::Vec3;
use oren_mapgen::{material::MapMaterial, tile_data::Facet, tile_mesh::WorldVertex};
use std::{collections::BTreeMap, io};

#[derive(Component)]
pub(crate) struct MapTerrain {
    /// Authored class of every triangle in Parry face order; `None` where the
    /// source disagrees about a shared triangle.
    faces: Box<[Option<MapMaterial>]>,
}

impl MapTerrain {
    pub(super) fn material_at(&self, face: usize) -> Option<MapMaterial> {
        self.faces.get(face).copied().flatten()
    }

    pub(super) fn from_verified_mesh(collider: &Collider, facets: &[Facet]) -> io::Result<Self> {
        let mut source_materials = BTreeMap::new();
        for facet in facets {
            let mut corners = facet.triangle;
            corners.sort_unstable();
            let material = MapMaterial::try_from(facet.material).ok();
            source_materials
                .entry(corners)
                .and_modify(|seen| {
                    if *seen != material {
                        *seen = None;
                    }
                })
                .or_insert(material);
        }

        // Parry can reindex vertices while joining shared edges. Address its final
        // face order by exact millimetre triangles instead of using source indices.
        let mesh = collider
            .shape()
            .as_trimesh()
            .ok_or_else(|| io::Error::other("verified map collider is not a triangle mesh"))?;
        let faces = mesh
            .triangles()
            .map(|face| {
                let mut corners = [face.a, face.b, face.c].map(millimetres);
                corners.sort_unstable();
                source_materials.get(&corners).copied().flatten()
            })
            .collect();
        Ok(Self { faces })
    }

    /// Drivable class under a wheel ray; walls, roofs and water answer `None`.
    pub(crate) fn wheel_material(
        &self,
        collider: &Collider,
        position: &Position,
        rotation: &Rotation,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
    ) -> Option<MapMaterial> {
        self.face_material(collider, position, rotation, origin, direction, distance)
            .filter(|&material| drive_profile(material).is_some())
    }

    /// Authored class of the triangle a ray met, of any kind.
    pub(crate) fn face_material(
        &self,
        collider: &Collider,
        position: &Position,
        rotation: &Rotation,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
    ) -> Option<MapMaterial> {
        let local = rotation.0.inverse();
        let ray = Ray::new(local * (origin - position.0), local * direction);
        // Query only the already selected closest collider. Normal and distance
        // from the broad-phase ray still determine the physical load.
        const RAY_REPLAY_TOLERANCE_M: f32 = 0.002;
        let hit = collider.shape_scaled().cast_local_ray_and_get_normal(
            &ray,
            distance + RAY_REPLAY_TOLERANCE_M,
            true,
        )?;
        if (distance - hit.time_of_impact).abs() > RAY_REPLAY_TOLERANCE_M {
            return None;
        }
        self.material_at(hit.subshape as usize)
    }
}

fn millimetres(point: Vec3) -> WorldVertex {
    point
        .to_array()
        .map(|axis| (f64::from(axis) * 1000.0).round() as i32)
}

pub(crate) fn drive_profile(material: MapMaterial) -> Option<&'static str> {
    match material {
        MapMaterial::Road => Some("asphalt"),
        MapMaterial::Terrain => Some("dirt"),
        MapMaterial::Green => Some("grass"),
        MapMaterial::Sidewalk => Some("tile"),
        _ => None,
    }
}
