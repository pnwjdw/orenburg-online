//! Read-only camera sweep over the same local triangles used by map physics.

use super::{build_collision, to_world_origin};
use avian3d::{
    parry::{
        math::Pose,
        query::{ShapeCastOptions, cast_shapes},
        shape::Ball,
    },
    prelude::Collider,
};
use bevy_math::Vec3;
use oren_mapgen::tile_data::Tile;
use std::io;

/// Read-only acceleration for one verified camera tile, including verified empty tiles.
pub struct TileCameraCollision {
    origin: Vec3,
    collider: Option<Collider>,
}

impl TileCameraCollision {
    /// Build the same BVH as the authoritative server from the already verified tile.
    pub fn from_verified_tile(tile: &Tile) -> io::Result<Self> {
        Ok(Self {
            origin: to_world_origin(tile.id),
            collider: build_collision(tile.id, &tile.collision)?,
        })
    }

    /// Distance until a camera sphere hits the tile. The direction is unit length.
    pub fn sweep(
        &self,
        origin: Vec3,
        direction: Vec3,
        maximum: f32,
        radius: f32,
    ) -> io::Result<Option<f32>> {
        let Some(collider) = &self.collider else {
            return Ok(None);
        };
        let hit = cast_shapes(
            &Pose::from_translation(origin - self.origin),
            direction,
            &Ball::new(radius),
            &Pose::IDENTITY,
            Vec3::ZERO,
            collider.shape_scaled().as_ref(),
            ShapeCastOptions::with_max_time_of_impact(maximum),
        )
        .map_err(|_| io::Error::other("Коллизия тайла не поддерживает проверку камеры"))?;
        Ok(hit.map(|hit| hit.time_of_impact))
    }
}
