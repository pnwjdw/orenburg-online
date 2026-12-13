//! Water columns from the same verified near tile installed for server collision.

use super::{
    CharacterDefinition, CharacterMotor, Collider, Dir3, Entity, MapArrival, Pending, Position,
    Quat, RunSystemOnce, SpatialQuery, SpatialQueryFilter, Vec3,
};
use super::{Target, source_ground, triangle_height};
use crate::{SimError, map_collision::CollisionStream};
use bevy_ecs::world::World;
use oren_mapgen::material::MapMaterial;

const WATER_LEVEL_M: f32 = 0.0;

/// Run before the accepted commands and the next motor step. High city streets
/// never need a scan of all water facets in a near tile.
pub(super) fn refresh(world: &mut World, stream: &CollisionStream) -> Result<(), SimError> {
    let Some(actor) = world
        .get_resource::<crate::Session>()
        .and_then(|s| s.player)
    else {
        return Ok(());
    };
    let Some(position) = world.get::<Position>(actor).map(|p| p.0) else {
        return Ok(());
    };
    if world.get::<CharacterMotor>(actor).is_none() {
        return Ok(());
    }
    let foot_y = position.y - world.resource::<CharacterDefinition>().height * 0.5;
    let contact = if foot_y <= WATER_LEVEL_M + 0.15
        && crate::vehicle_world::riding::seated_vehicle(world, actor).is_none()
    {
        query(stream, world, position.to_array())?
    } else {
        MapWaterContact::NotConfigured
    };
    let column = match contact {
        MapWaterContact::Column(column)
            if column.point != MapWaterPoint::BelowBed && foot_y < column.surface_y =>
        {
            if crate::interactions::busy(world) {
                crate::interactions::release(world, actor)?;
            }
            Some((column.surface_y, column.bed_y))
        }
        _ => None,
    };
    world
        .get_mut::<CharacterMotor>(actor)
        .ok_or(SimError::Invariant("water motor"))?
        .set_water_column(column);
    Ok(())
}

/// A saved wet position may be resumed only on the same live column. Neither a
/// map click nor a normal teleport can bypass the dry-ground placement rules.
pub(super) fn validate_saved(
    world: &mut World,
    stream: &CollisionStream,
    pending: Pending,
    collider: Entity,
    capsule: &Collider,
) -> Result<Option<MapArrival>, SimError> {
    let Some(y) = pending.exact_y else {
        return Ok(None);
    };
    let [x, z] = pending.target.xz;
    let centre = Vec3::new(x, y, z);
    let MapWaterContact::Column(column) = query(stream, world, centre.to_array())? else {
        return Ok(None);
    };
    let feet = y - world.resource::<CharacterDefinition>().height * 0.5;
    if feet > column.surface_y + world.resource::<CharacterDefinition>().skin_width * 2.
        || feet < column.bed_y - super::PHYSICAL_RAY_TOLERANCE_M
    {
        return Ok(None);
    }
    let capsule = capsule.clone();
    world
        .run_system_once(move |spatial: SpatialQuery| {
            let filter = SpatialQueryFilter::from_excluded_entities(pending.actor);
            let start = centre.with_y(column.bed_y + 0.25);
            let hit =
                spatial.cast_ray_predicate(start, Dir3::NEG_Y, 0.5, true, &filter, &|entity| {
                    entity == collider
                })?;
            let measured = start.y - hit.distance;
            if (measured - column.bed_y).abs() > super::PHYSICAL_RAY_TOLERANCE_M
                || !spatial
                    .shape_intersections(&capsule, centre, Quat::IDENTITY, &filter)
                    .is_empty()
            {
                return None;
            }
            Some(MapArrival {
                chunk: column.chunk,
                position: centre.to_array(),
                ground_y: measured,
                material: MapMaterial::Terrain as u16,
            })
        })
        .map_err(|_| SimError::Invariant("saved water placement"))
}

/// A read-only water sample for one world-space point on the authoritative map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapWaterContact {
    /// This simulation has no streamed map selected.
    NotConfigured,
    /// The verified index has no tile that owns the point.
    OutsideCatalogue([i32; 2]),
    /// The tile is in the index and its current physical view is unavailable.
    Unloaded([i32; 2]),
    /// The verified tile has no water volume at the point's horizontal location.
    Dry([i32; 2]),
    /// A water facet at this point lacks a verified level or a matching solid bed.
    UnverifiedColumn([i32; 2]),
    /// Both the water footprint and its physical bed are verified.
    Column(MapWaterColumn),
}

/// Where the supplied point lies relative to the verified water volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapWaterPoint {
    /// A point above the surface is dry, including on a bridge over water.
    AboveSurface,
    /// The point is in the water volume, including its surface and bed boundaries.
    InWater,
    /// The point lies below the verified bed.
    BelowBed,
}

/// Exact water column for the current loaded tile and sampled horizontal point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapWaterColumn {
    /// Tile that owns the horizontal sample under the map's half-open convention.
    pub chunk: [i32; 2],
    /// World Y of the verified water surface in metres.
    pub surface_y: f32,
    /// World Y of the verified physically backed terrain in metres.
    pub bed_y: f32,
    /// Optional physically backed dry surface over this water column.
    pub dry_support: Option<MapWaterDrySupport>,
    /// Classification of the supplied point.
    pub point: MapWaterPoint,
}

/// A dry surface above the water at the queried X/Z, such as a bridge deck.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapWaterDrySupport {
    /// World Y of the matching solid facet in metres.
    pub y: f32,
    /// Stable map material identifier from the primary tile.
    pub material: u16,
}

pub(in crate::map_collision) fn query(
    stream: &CollisionStream,
    world: &World,
    point: [f32; 3],
) -> Result<MapWaterContact, SimError> {
    if !oren_shared::surfaces::is_world_position(point) {
        return Err(SimError::Gameplay(
            "Недопустимая координата контакта с водой".into(),
        ));
    }
    let [x, y, z] = point;
    let target = Target::new([x, z])?;
    let id = target.tile;
    let chunk = [id.x, id.z];
    if !stream.catalogues(id) {
        return Ok(MapWaterContact::OutsideCatalogue(chunk));
    }
    let Some(tile) = stream
        .verified_tile(id)
        .filter(|_| stream.physics_loaded_at(world, id))
    else {
        return Ok(MapWaterContact::Unloaded(chunk));
    };

    let at = target.local_mm();
    let mut facets = tile.lods[0]
        .iter()
        .filter(|facet| facet.material == MapMaterial::Water as u16)
        .filter(|facet| triangle_height(facet.triangle, at).is_some())
        .peekable();
    if facets.peek().is_none() {
        return Ok(MapWaterContact::Dry(chunk));
    }
    if facets.any(|facet| facet.triangle.iter().any(|vertex| vertex[1] != 0)) {
        return Ok(MapWaterContact::UnverifiedColumn(chunk));
    }
    let Some(bed_mm) = tile.lods[0]
        .iter()
        .filter(|facet| facet.material == MapMaterial::Terrain as u16)
        .filter_map(|facet| {
            let height = triangle_height(facet.triangle, at)?;
            tile.collision.contains(&facet.triangle).then_some(height)
        })
        .max_by(f64::total_cmp)
    else {
        return Ok(MapWaterContact::UnverifiedColumn(chunk));
    };
    if bed_mm >= 0.0 {
        return Ok(MapWaterContact::Dry(chunk));
    }
    if tile.collision.iter().any(|triangle| {
        triangle.iter().all(|vertex| vertex[1] == 0) && triangle_height(*triangle, at).is_some()
    }) {
        return Ok(MapWaterContact::UnverifiedColumn(chunk));
    }
    let bed_y = (bed_mm * 0.001) as f32;
    let point = if y > WATER_LEVEL_M {
        MapWaterPoint::AboveSurface
    } else if y < bed_y {
        MapWaterPoint::BelowBed
    } else {
        MapWaterPoint::InWater
    };
    Ok(MapWaterContact::Column(MapWaterColumn {
        chunk,
        surface_y: WATER_LEVEL_M,
        bed_y,
        dry_support: source_ground(tile, target)
            .map(|(y, material)| MapWaterDrySupport { y, material }),
        point,
    }))
}
