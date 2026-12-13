//! Authoritative startup and verified pedestrian transfers for the staged city.

use super::{CollisionStream, MapTerrain};
use crate::{Definitions, Session, SimError, vehicle_chassis::SurfaceDefinitions};
use avian3d::prelude::{Collider, Position, Rotation, SpatialQuery, SpatialQueryFilter};
use bevy_ecs::{
    entity::Entity,
    query::With,
    system::{Query, RunSystemOnce},
    world::World,
};
use bevy_math::{Dir3, Quat, Vec3};
use oren_characters::sim::{CharacterDefinition, CharacterMotor};
use oren_mapgen::{
    chunks::{ChunkId, PointMm},
    material::MapMaterial,
    storage::MapStorage,
    tile_data::Tile,
    tile_mesh::WorldVertex,
};
use serde::Deserialize;
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

mod placement;
pub(crate) mod places;
pub(crate) mod recovery;
pub(crate) mod walk_guard;
pub(super) mod water;
pub use water::{MapWaterColumn, MapWaterContact, MapWaterDrySupport, MapWaterPoint};

/// Explicit opt-in configuration for the headless map runtime.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRuntimeConfig {
    version: u16,
    index: PathBuf,
    source_sha256: String,
    #[serde(default)]
    index_sha256: Option<String>,
    spawn_xz: [f32; 2],
}

impl MapRuntimeConfig {
    /// Read a versioned runtime selection. The index path is relative to the runtime root.
    pub fn from_ron(text: &str) -> Result<Self, SimError> {
        let config: Self =
            ron::from_str(text).map_err(|error| SimError::Definition(error.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), SimError> {
        if self.version != 1
            || self.index.components().next().is_none()
            || self
                .index
                .components()
                .any(|segment| !matches!(segment, Component::Normal(_)))
            || !valid_sha256(&self.source_sha256)
            || self
                .index_sha256
                .as_deref()
                .is_some_and(|sha| !valid_sha256(sha))
        {
            return Err(SimError::Definition("Конфигурация физической карты".into()));
        }
        Target::new(self.spawn_xz)?;
        Ok(())
    }

    /// Open one pinned index for both visual streaming and authoritative physics.
    pub fn open_pinned(self, root: &Path) -> Result<VerifiedMap, SimError> {
        if self.index_sha256.is_none() {
            return Err(SimError::Definition(
                "Для клиента нужен SHA-256 индекса карты".into(),
            ));
        }
        self.resolve(root)
    }

    pub(crate) fn resolve(self, root: &Path) -> Result<VerifiedMap, SimError> {
        self.validate()?;
        let root = root.canonicalize()?;
        let index = root.join(self.index).canonicalize()?;
        if !index.starts_with(&root) {
            return Err(SimError::Definition(
                "Индекс карты находится вне игры".into(),
            ));
        }
        let storage = MapStorage::open_index(index)?;
        if storage.index().source.sha256 != self.source_sha256 {
            return Err(SimError::Definition(
                "Индекс относится к другой исходной выгрузке карты".into(),
            ));
        }
        if self
            .index_sha256
            .is_some_and(|sha| sha != storage.index_sha256())
        {
            return Err(SimError::Definition(
                "SHA-256 индекса карты не совпадает".into(),
            ));
        }
        Ok(VerifiedMap {
            storage: Arc::new(storage),
            spawn: Target::new(self.spawn_xz)?,
        })
    }
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A single verified index shared by an embedded world and its presentation.
#[derive(Clone)]
pub struct VerifiedMap {
    storage: Arc<MapStorage>,
    spawn: Target,
}

impl VerifiedMap {
    /// Use another validated startup position within the same verified index.
    pub fn with_spawn(mut self, xz: [f32; 2]) -> Result<Self, SimError> {
        self.spawn = Target::new(xz)?;
        Ok(self)
    }

    /// The exact immutable catalog of verified tile identities.
    pub fn storage(&self) -> Arc<MapStorage> {
        Arc::clone(&self.storage)
    }

    /// The authoritative starting tile before the first player snapshot is received.
    pub fn spawn_tile(&self) -> ChunkId {
        self.spawn.tile
    }

    /// Exact horizontal start configured for the first player placement.
    pub fn spawn_xz(&self) -> [f32; 2] {
        self.spawn.xz
    }
}

/// Physical evidence for a completed startup or relocation.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct MapArrival {
    /// Signed coordinates of the verified tile.
    pub chunk: [i32; 2],
    /// Authoritative standing capsule center when the transfer was committed.
    pub position: [f32; 3],
    /// Ray hit on the exact installed map collider, in metres.
    pub ground_y: f32,
    /// Source near-geometry material that matched the installed triangle.
    pub material: u16,
}

/// Read-only state of the last explicit travel request.
#[derive(Clone, Debug, PartialEq)]
pub enum MapTravelStatus {
    /// The old world stays installed while workers verify and prepare the destination.
    Waiting,
    /// A verified placement was committed at a fixed-step boundary.
    Arrived(MapArrival),
    /// The old world was retained and the player was released from the wait.
    Rejected(String),
}

#[derive(Clone, Copy)]
struct Target {
    xz: [f32; 2],
    tile: ChunkId,
}

impl Target {
    fn new(xz: [f32; 2]) -> Result<Self, SimError> {
        let [x, z] = xz;
        if !oren_shared::surfaces::is_world_position([x, 0.0, z]) {
            return Err(SimError::Gameplay(
                "Недопустимая координата назначения карты".into(),
            ));
        }
        // Chunk borders are integer millimetres. Floor only for ownership of
        // the half-open tile, including immediately west or north of a border.
        // The validated world limits keep these millimetres well inside i32.
        let [x, z] = xz.map(|metres| metres_in_mm(metres).floor() as i32);
        Ok(Self {
            xz,
            tile: ChunkId::containing(PointMm { x, z }),
        })
    }

    fn local_mm(self) -> [f64; 2] {
        let origin = self.tile.origin_mm();
        std::array::from_fn(|axis| metres_in_mm(self.xz[axis]) - origin[axis] as f64)
    }
}

fn metres_in_mm(metres: f32) -> f64 {
    f64::from(metres) * 1000.0
}

#[derive(Clone, Copy)]
struct Pending {
    target: Target,
    actor: Option<Entity>,
    exact_y: Option<f32>,
}

pub(crate) struct MapRuntime {
    stream: CollisionStream,
    pending: Option<Pending>,
    status: MapTravelStatus,
    spawn_ready: bool,
}

impl MapRuntime {
    pub(crate) fn start(map: VerifiedMap) -> Result<Self, SimError> {
        let target = map.spawn;
        let mut stream = CollisionStream::start(map.storage)?;
        stream.request_destination(Some(target.tile))?;
        Ok(Self {
            stream,
            pending: Some(Pending {
                target,
                actor: None,
                exact_y: None,
            }),
            status: MapTravelStatus::Waiting,
            spawn_ready: false,
        })
    }

    pub(crate) fn spawn_ready(&self) -> bool {
        self.spawn_ready
    }
    pub(crate) fn status(&self) -> &MapTravelStatus {
        &self.status
    }

    pub(crate) fn water_contact(
        &self,
        world: &World,
        point: [f32; 3],
    ) -> Result<MapWaterContact, SimError> {
        self.stream.water_contact(world, point)
    }

    pub(crate) fn request(
        &mut self,
        world: &mut World,
        actor: Entity,
        xz: [f32; 2],
        exact_y: Option<f32>,
    ) -> Result<(), SimError> {
        let target = Target::new(xz)?;
        if exact_y.is_some_and(|y| !oren_shared::surfaces::is_world_position([xz[0], y, xz[1]])) {
            return Err(SimError::Gameplay("Недопустимая координата высоты".into()));
        }
        let mut motor = world
            .get_mut::<CharacterMotor>(actor)
            .ok_or_else(|| SimError::Gameplay("Для переноса игрок должен быть пешком".into()))?;
        self.stream.request_destination(Some(target.tile))?;
        self.stream.retry(target.tile);
        motor.hold_for_map(true);
        self.pending = Some(Pending {
            target,
            actor: Some(actor),
            exact_y,
        });
        self.status = MapTravelStatus::Waiting;
        Ok(())
    }

    pub(crate) fn before_step(&mut self, world: &mut World) -> Result<(), SimError> {
        if self.pending.is_none()
            && let Some(actor) = world
                .get_resource::<Session>()
                .and_then(|session| session.player)
            && let Some(position) = world.get::<Position>(actor)
            && let Ok(target) = Target::new([position.0.x, position.0.z])
        {
            self.stream.follow_player(world, target.tile);
        }
        self.stream.poll(world, None)?;
        walk_guard::refresh(world, &self.stream, self.pending.is_none());
        let Some(pending) = self.pending else {
            return water::refresh(world, &self.stream);
        };
        let id = pending.target.tile;
        if let Some(error) = self.stream.failure(id) {
            return self.reject(world, pending, error.to_owned());
        }
        if !self.stream.physics_loaded_at(world, id) {
            return Ok(());
        }
        let definition = world.resource::<CharacterDefinition>();
        let capsule = definition.capsule(false)?;
        let respawn = crate::map_travel::respawning(world);
        // The feet can cross the shoreline during the very tick the user saves.
        // Probe the live column at the saved point even before the next wet sample.
        let water_load = pending.exact_y.is_some_and(|y| {
            y - definition.height * 0.5 <= definition.skin_width * 2.
                || crate::world_save::restoring_water(world)
        }) && crate::world_save::pending(world);
        let source = self.stream.verified_tile(id).and_then(|tile| {
            if let Some(y) = pending.exact_y {
                let highest_ground = y - (definition.height * 0.5 + definition.skin_width);
                dry_surface_below(tile, pending.target, highest_ground)
            } else {
                source_ground(tile, pending.target)
            }
        });
        if !respawn && !water_load && source.is_none() {
            return self.reject(
                world,
                pending,
                "В назначении нет проверенной сухой поверхности".into(),
            );
        };
        let Some(collider) = self.stream.collider_entity(id) else {
            return self.reject(
                world,
                pending,
                "У назначения нет физической поверхности карты".into(),
            );
        };
        let destination = if respawn {
            recovery::hospital(world, pending, collider, &capsule)?
        } else if water_load
            && let Some(wet) =
                water::validate_saved(world, &self.stream, pending, collider, &capsule)?
        {
            Some(wet)
        } else if let Some((source_y, material)) = source {
            validate_placement(world, pending, collider, source_y, material, &capsule)?
        } else {
            None
        };
        let Some(arrival) = destination else {
            return self.reject(
                world,
                pending,
                "Капсула не помещается на проверенной опоре назначения".into(),
            );
        };
        if let Some(actor) = pending.actor
            && (world.get::<CharacterMotor>(actor).is_none()
                || world.get::<Position>(actor).is_none())
        {
            return self.reject(
                world,
                pending,
                "Тело игрока изменилось во время подготовки".into(),
            );
        }
        if self.stream.accept_destination(world) != Some(id) {
            return Err(SimError::Invariant("verified destination was not accepted"));
        }
        if let Some(actor) = pending.actor {
            let mut entity = world.entity_mut(actor);
            let mut motor = entity
                .get_mut::<CharacterMotor>()
                .ok_or(SimError::Invariant("verified map transfer lost its motor"))?;
            motor.finish_map_relocation();
            entity.insert((Position(Vec3::from_array(arrival.position)), capsule));
        } else {
            world.resource_mut::<Definitions>().initial.spawn_position = arrival.position;
            self.spawn_ready = true;
        }
        self.pending = None;
        self.status = MapTravelStatus::Arrived(arrival);
        water::refresh(world, &self.stream)
    }

    fn reject(
        &mut self,
        world: &mut World,
        pending: Pending,
        error: String,
    ) -> Result<(), SimError> {
        self.stream.request_destination(None)?;
        self.pending = None;
        if let Some(actor) = pending.actor {
            if let Some(mut motor) = world.get_mut::<CharacterMotor>(actor) {
                motor.hold_for_map(false);
            }
            self.status = MapTravelStatus::Rejected(error);
            Ok(())
        } else {
            self.status = MapTravelStatus::Rejected(error.clone());
            Err(SimError::Definition(error))
        }
    }

    pub(crate) fn close(self, world: &mut World) {
        self.stream.close(world);
    }
}

pub(crate) fn without_arena_bindings(definitions: &SurfaceDefinitions) -> SurfaceDefinitions {
    let mut definitions = definitions.clone();
    definitions.arena_bindings.clear();
    definitions.blocked_climbs.clear();
    definitions
}

fn triangle_height(triangle: [WorldVertex; 3], [x, z]: [f64; 2]) -> Option<f64> {
    let [a, b, c] = triangle.map(|point| point.map(f64::from));
    let [ux, uz] = [b[0] - a[0], b[2] - a[2]];
    let [vx, vz] = [c[0] - a[0], c[2] - a[2]];
    let determinant = ux * vz - uz * vx;
    if determinant == 0.0 {
        return None;
    }
    let [dx, dz] = [x - a[0], z - a[2]];
    let u = (dx * vz - dz * vx) / determinant;
    let v = (ux * dz - uz * dx) / determinant;
    (u >= -1e-9 && v >= -1e-9 && u + v <= 1.0 + 1e-9)
        .then_some(a[1] + u * (b[1] - a[1]) + v * (c[1] - a[1]))
}

fn source_ground(tile: &Tile, target: Target) -> Option<(f32, u16)> {
    dry_surface_below(tile, target, f32::INFINITY)
}

fn dry_surface_below(tile: &Tile, target: Target, highest_y: f32) -> Option<(f32, u16)> {
    let at = target.local_mm();
    tile.lods[0]
        .iter()
        .filter_map(|facet| {
            let material = MapMaterial::try_from(facet.material).ok()?;
            if !matches!(
                material,
                MapMaterial::Terrain
                    | MapMaterial::Road
                    | MapMaterial::Sidewalk
                    | MapMaterial::Green
            ) {
                return None;
            }
            let height = (triangle_height(facet.triangle, at)? * 0.001) as f32;
            (height > 0.0 && height <= highest_y && tile.collision.contains(&facet.triangle))
                .then_some((height, material as u16))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
}

const PHYSICAL_RAY_TOLERANCE_M: f32 = 0.002;

fn validate_placement(
    world: &mut World,
    pending: Pending,
    collider: Entity,
    source_y: f32,
    material: u16,
    capsule: &Collider,
) -> Result<Option<MapArrival>, SimError> {
    let definition = world.resource::<CharacterDefinition>();
    let min_up = definition.max_slope_degrees.to_radians().cos();
    let actor_clearance = definition.height * 0.5 + definition.skin_width;
    let radial_clearance = definition.radius + definition.skin_width;
    let [x, z] = pending.target.xz;
    let tile = pending.target.tile;
    let capsule = capsule.clone();
    world
        .run_system_once(
            move |query: SpatialQuery,
                  terrain: Query<(&Collider, &Position, &Rotation), With<MapTerrain>>| {
                let start = Vec3::new(x, source_y + 0.25, z);
                let filter = SpatialQueryFilter::default().with_excluded_entities(pending.actor);
                let ground = query.cast_ray_predicate(
                    start,
                    Dir3::NEG_Y,
                    0.50,
                    true,
                    &filter,
                    &|entity| entity == collider,
                )?;
                let ground_y = start.y - ground.distance;
                if ground_y <= 0.0
                    || (source_y - ground_y).abs() > PHYSICAL_RAY_TOLERANCE_M
                    || ground.normal.y < min_up
                {
                    return None;
                }
                // A ray establishes the ground under the axis. On an incline the
                // spherical foot needs the skin gap along the contact normal.
                // Leave X/Z exact so the first fixed step need not move the foot sideways.
                let normal_y = ground.normal.y.min(1.0);
                let slope_clearance = radial_clearance * (normal_y.recip() - 1.0);
                let standing_y = ground_y + actor_clearance + slope_clearance;
                let position = Vec3::new(x, pending.exact_y.unwrap_or(standing_y), z);
                if position.y < standing_y
                    || !oren_shared::surfaces::is_world_position(position.to_array())
                {
                    return None;
                }
                let overlaps =
                    query.shape_intersections(&capsule, position, Quat::IDENTITY, &filter);
                if !overlaps.is_empty()
                    && !placement::verified_clear_of_support(
                        collider,
                        &overlaps,
                        &capsule,
                        position,
                        terrain.get(collider).ok(),
                    )
                {
                    return None;
                }
                Some(MapArrival {
                    chunk: [tile.x, tile.z],
                    position: position.to_array(),
                    ground_y,
                    material,
                })
            },
        )
        .map_err(|_| SimError::Invariant("map physics query unavailable"))
}
