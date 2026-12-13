//! Authoritative lifetime of physical map tiles.

use super::{
    MapTileCollision, prepare_tile_collision,
    runtime::{MapWaterContact, water},
};
use crate::SimError;
use avian3d::collider_tree::{ColliderTreeProxyKey, ColliderTrees};
use bevy_ecs::{entity::Entity, world::World};
use bevy_time::{Fixed, Time};
use oren_mapgen::{
    chunks::ChunkId,
    storage::MapStorage,
    streaming::{Interests, Stream},
    tile_data::Tile,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

const BUILD_LIMIT: usize = 8;
const INSERT_LIMIT: usize = 4;

/// Owns the authoritative near-map collider entities and their background work.
pub struct CollisionStream {
    reads: Stream,
    builds: CollisionBuilds,
    center: Option<ChunkId>,
    destination: Option<ChunkId>,
    active: BTreeMap<ChunkId, ActiveTile>,
    in_flight: BTreeSet<ChunkId>,
    failed: BTreeMap<ChunkId, String>,
}

struct ActiveTile {
    entity: Option<Entity>,
    trunks: Option<Entity>,
    inserted_at: Duration,
}

impl CollisionStream {
    /// Start background tile reads and cold mesh construction for an immutable index.
    pub fn start(storage: Arc<MapStorage>) -> io::Result<Self> {
        Ok(Self {
            reads: Stream::start(storage)?,
            builds: CollisionBuilds::start()?,
            center: None,
            destination: None,
            active: BTreeMap::new(),
            in_flight: BTreeSet::new(),
            failed: BTreeMap::new(),
        })
    }

    /// Established physical neighborhood that remains active during teleport preparation.
    pub fn center(&self) -> Option<ChunkId> {
        self.center
    }

    /// Move the physical interest after ordinary travel into a verified adjacent tile.
    /// The old center remains valid if that tile has not yet entered Avian.
    pub(super) fn follow_player(&mut self, world: &World, tile: ChunkId) {
        if self.destination.is_none()
            && self.center.is_some_and(|previous| {
                previous != tile
                    && previous.x.abs_diff(tile.x).max(previous.z.abs_diff(tile.z)) <= 1
            })
            && self.physics_loaded_at(world, tile)
        {
            self.center = Some(tile);
        }
    }

    pub(super) fn catalogues(&self, id: ChunkId) -> bool {
        self.reads.contains(id)
    }

    /// Read the verified water column and solid bed at a world point without changing streaming.
    pub fn water_contact(
        &self,
        world: &World,
        point: [f32; 3],
    ) -> Result<MapWaterContact, SimError> {
        water::query(self, world, point)
    }

    /// Reserve a second physical neighborhood. Passing `None` cancels the reservation.
    pub fn request_destination(&mut self, destination: Option<ChunkId>) -> io::Result<()> {
        if destination.is_some_and(|id| !self.reads.contains(id)) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Тайл назначения отсутствует в карте",
            ));
        }
        self.destination = destination;
        Ok(())
    }

    /// Install completed colliders and retire tiles no longer needed before a fixed step.
    ///
    /// Tile reads and Avian mesh construction run in workers. Only the authoritative
    /// caller writes entities. The established neighborhood survives until arrival.
    pub fn poll(&mut self, world: &mut World, camera: Option<ChunkId>) -> io::Result<()> {
        if !world.contains_resource::<ColliderTrees>() {
            return Err(io::Error::other(
                "В мире отсутствует физическая система карты",
            ));
        }
        let inserted_at = world
            .get_resource::<Time<Fixed>>()
            .ok_or_else(|| io::Error::other("В мире отсутствуют фиксированные часы карты"))?
            .elapsed();
        self.reads.update(Interests {
            camera,
            player: self.center,
            destination: self.destination,
        })?;
        let reads = &self.reads;
        self.active.retain(|&id, tile| {
            let keep = reads.wants_collision(id);
            if !keep {
                for entity in [tile.entity, tile.trunks].into_iter().flatten() {
                    world.despawn(entity);
                }
            }
            keep
        });
        self.failed.retain(|&id, _| reads.wants_collision(id));

        for _ in 0..INSERT_LIMIT {
            let (id, result) = match self.builds.output.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Err(builds_closed()),
            };
            self.in_flight.remove(&id);
            if reads.wants_collision(id) {
                match result {
                    Ok((bundle, trunks)) => {
                        let entity = bundle.map(|bundle| world.spawn(bundle).id());
                        let trunks = trunks.map(|trunks| world.spawn(trunks).id());
                        self.active.insert(
                            id,
                            ActiveTile {
                                entity,
                                trunks,
                                inserted_at,
                            },
                        );
                    }
                    Err(error) => {
                        self.failed.insert(id, error.to_string());
                    }
                }
            }
        }
        self.queue_builds()
    }

    fn queue_builds(&mut self) -> io::Result<()> {
        let mut space = BUILD_LIMIT.saturating_sub(self.in_flight.len());
        if space == 0 {
            return Ok(());
        }
        let mut next: Vec<_> = self
            .reads
            .ready()
            .filter_map(|(id, usage, tile)| {
                (usage.collision
                    && !self.in_flight.contains(&id)
                    && !self.active.contains_key(&id)
                    && !self.failed.contains_key(&id))
                .then_some((id, tile))
            })
            .collect();
        next.sort_unstable_by_key(|(id, _)| {
            (Some(*id) != self.destination, Some(*id) != self.center, *id)
        });
        let input = self.builds.input.as_ref().ok_or_else(builds_closed)?;
        for (id, tile) in next {
            match input.try_send((id, Arc::clone(tile))) {
                Ok(()) => {
                    self.in_flight.insert(id);
                    space -= 1;
                    if space == 0 {
                        break;
                    }
                }
                Err(mpsc::TrySendError::Full(_)) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(builds_closed()),
            }
        }
        Ok(())
    }

    pub(super) fn verified_tile(&self, id: ChunkId) -> Option<&Tile> {
        self.reads.ready().find_map(|(coord, usage, tile)| {
            (coord == id && usage.collision).then_some(tile.as_ref())
        })
    }

    pub(super) fn collider_entity(&self, id: ChunkId) -> Option<Entity> {
        self.active.get(&id)?.entity
    }

    /// Whether physical data has arrived and Avian has stepped with the installed proxy.
    ///
    /// A verified empty mesh is loaded too. Loading a tile cannot guarantee there is
    /// a ground hit at an arbitrary point in it.
    pub fn physics_loaded_at(&self, world: &World, id: ChunkId) -> bool {
        let Some(tile) = self.active.get(&id) else {
            return false;
        };
        if !world
            .get_resource::<Time<Fixed>>()
            .is_some_and(|time| time.elapsed() > tile.inserted_at)
        {
            return false;
        }
        let Some(entity) = tile.entity else {
            return true;
        };
        let Some(&key) = world.get::<ColliderTreeProxyKey>(entity) else {
            return false;
        };
        key.is_static()
            && world
                .get_resource::<ColliderTrees>()
                .and_then(|trees| trees.get_proxy(key))
                .is_some_and(|proxy| proxy.collider == entity && proxy.body == Some(entity))
    }

    /// Complete one ready transfer. The caller can now move the player on the same
    /// authoritative tick after the fixed schedule. A later poll retires the old neighborhood.
    pub fn accept_destination(&mut self, world: &World) -> Option<ChunkId> {
        let destination = self.destination?;
        if !self.physics_loaded_at(world, destination) {
            return None;
        }
        self.center = Some(destination);
        self.destination = None;
        Some(destination)
    }

    /// Error from exact tile verification or cold physics construction, if any.
    pub fn failure(&self, id: ChunkId) -> Option<&str> {
        self.failed
            .get(&id)
            .or_else(|| self.reads.failures().get(&id))
            .map(String::as_str)
    }

    /// Re-request a repaired input or repeat a cold build for an interested tile.
    pub fn retry(&mut self, id: ChunkId) {
        self.reads.retry(id);
        self.failed.remove(&id);
    }

    /// Remove the collision entities when replacing this map in a living world.
    pub fn close(self, world: &mut World) {
        for tile in self.active.into_values() {
            for entity in [tile.entity, tile.trunks].into_iter().flatten() {
                world.despawn(entity);
            }
        }
    }
}

type Job = (ChunkId, Arc<Tile>);
type Built = (
    ChunkId,
    io::Result<(Option<MapTileCollision>, Option<super::MapTrunkCollision>)>,
);

struct CollisionBuilds {
    input: Option<mpsc::SyncSender<Job>>,
    output: mpsc::Receiver<Built>,
    worker: Option<thread::JoinHandle<()>>,
}

impl CollisionBuilds {
    fn start() -> io::Result<Self> {
        let (input, jobs) = mpsc::sync_channel::<Job>(BUILD_LIMIT);
        let (completed, output) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("map-collider".into())
            .spawn(move || {
                while let Ok((id, tile)) = jobs.recv() {
                    let built = prepare_tile_collision(&tile)
                        .map(|bundle| (bundle, super::prepare_trunks(&tile)));
                    if completed.send((id, built)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            input: Some(input),
            output,
            worker: Some(worker),
        })
    }
}

impl Drop for CollisionBuilds {
    fn drop(&mut self) {
        self.input.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn builds_closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Подготовка коллизии карты остановлена",
    )
}
