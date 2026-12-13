//! Queue verified map tile reads off the update thread.

use crate::{chunks::ChunkId, storage::MapStorage, tile_data::Tile};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex, mpsc},
    thread,
};

const READS_IN_FLIGHT: usize = 8;
const WORKER_COUNT: usize = 2;

/// Geometry level used for this tile's camera distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Closest surfaces and details.
    Near,
    /// Mid-distance surfaces.
    Medium,
    /// Distant tile geometry.
    Far,
}

/// The independent centers that keep rendering and physics loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interests {
    /// Render center. A detached camera may be far from the local player.
    pub camera: Option<ChunkId>,
    /// Established player center with authoritative collision.
    pub player: Option<ChunkId>,
    /// Awaiting collision for a teleport before changing player position.
    pub destination: Option<ChunkId>,
}

/// Geometry and collision required by consumers in this update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Use {
    /// Desired render geometry, if within the camera radius.
    pub render: Option<Level>,
    /// Requires delivery of the physical mesh.
    pub collision: bool,
}

/// Read at most eight tiles concurrently or waiting for a worker.
pub struct Stream {
    existing: BTreeSet<ChunkId>,
    wanted: BTreeMap<ChunkId, (Use, u32)>,
    available: BTreeMap<ChunkId, Arc<Tile>>,
    failures: BTreeMap<ChunkId, String>,
    queued: BTreeSet<ChunkId>,
    input: Option<mpsc::SyncSender<ChunkId>>,
    output: mpsc::Receiver<(ChunkId, io::Result<Tile>)>,
    workers: Vec<thread::JoinHandle<()>>,
}

impl Stream {
    /// Start two readers. Each uses the same immutable map index and verifies its input.
    pub fn start(storage: Arc<MapStorage>) -> io::Result<Self> {
        let existing = storage
            .index()
            .tiles
            .iter()
            .map(|entry| entry.id())
            .collect();
        let (input, requests) = mpsc::sync_channel(READS_IN_FLIGHT);
        let requests = Arc::new(Mutex::new(requests));
        let (completed, output) = mpsc::channel();
        let mut stream = Self {
            existing,
            wanted: BTreeMap::new(),
            available: BTreeMap::new(),
            failures: BTreeMap::new(),
            queued: BTreeSet::new(),
            input: Some(input),
            output,
            workers: Vec::with_capacity(WORKER_COUNT),
        };
        for index in 0..WORKER_COUNT {
            let requests = Arc::clone(&requests);
            let completed = completed.clone();
            let storage = Arc::clone(&storage);
            let worker = thread::Builder::new()
                .name(format!("map-tile-{index}"))
                .spawn(move || {
                    loop {
                        let result = match requests.lock() {
                            Ok(receiver) => receiver.recv(),
                            Err(_) => break,
                        };
                        let Ok(id) = result else { break };
                        let tile = storage.load_tile(id);
                        if completed.send((id, tile)).is_err() {
                            break;
                        }
                    }
                })?;
            stream.workers.push(worker);
        }
        Ok(stream)
    }

    /// Set new interests, drain completed reads, and queue a bounded amount of work.
    /// No disk access or waiting for a reader occurs on the calling thread.
    pub fn update(&mut self, interest: Interests) -> io::Result<()> {
        self.wanted = desired(&self.existing, interest);
        self.available.retain(|id, _| self.wanted.contains_key(id));
        self.failures.retain(|id, _| self.wanted.contains_key(id));
        loop {
            match self.output.try_recv() {
                Ok((id, tile)) => {
                    self.queued.remove(&id);
                    if self.wanted.contains_key(&id) {
                        match tile {
                            Ok(tile) => {
                                self.available.insert(id, Arc::new(tile));
                            }
                            Err(error) => {
                                self.failures.insert(id, error.to_string());
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "Чтение карты завершилось",
                    ));
                }
            }
        }

        let mut remaining = READS_IN_FLIGHT.saturating_sub(self.queued.len());
        if remaining == 0 {
            return Ok(());
        }
        let mut next = self
            .wanted
            .iter()
            .filter(|(id, _)| {
                !self.available.contains_key(id)
                    && !self.failures.contains_key(id)
                    && !self.queued.contains(id)
            })
            .map(|(&id, &(usage, distance))| (!usage.collision, distance, id))
            .collect::<Vec<_>>();
        next.sort_unstable();
        let input = self
            .input
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "Очередь карты закрыта"))?;
        for (_, _, id) in next {
            match input.try_send(id) {
                Ok(()) => {
                    self.queued.insert(id);
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
                Err(mpsc::TrySendError::Full(_)) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "Чтение карты остановлено",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Enumerate requested tiles whose exact bytes have arrived.
    pub fn ready(&self) -> impl Iterator<Item = (ChunkId, Use, &Arc<Tile>)> {
        self.available
            .iter()
            .filter_map(|(&id, tile)| self.wanted.get(&id).map(|&(usage, _)| (id, usage, tile)))
    }

    /// Failures remain attached to the requested tile until it leaves the area or is retried.
    pub fn failures(&self) -> &BTreeMap<ChunkId, String> {
        &self.failures
    }

    /// Let a caller request a repaired tile again without discarding other data.
    pub fn retry(&mut self, id: ChunkId) {
        self.failures.remove(&id);
    }

    /// Whether the verified index contains this coordinate.
    pub fn contains(&self, id: ChunkId) -> bool {
        self.existing.contains(&id)
    }

    /// Desired visual level for a camera tile, including reads still pending.
    pub fn render_level(&self, id: ChunkId) -> Option<Level> {
        self.wanted.get(&id).and_then(|(usage, _)| usage.render)
    }

    /// Whether a player or pending destination requires this physical tile.
    pub fn wants_collision(&self, id: ChunkId) -> bool {
        self.wanted
            .get(&id)
            .is_some_and(|(usage, _)| usage.collision)
    }

    /// Motion is allowed only when the destination tile's collider has been inserted
    /// by the physics consumer. Merely reading tile bytes does not unblock the player.
    pub fn has_collision(&self, id: ChunkId, installed: &BTreeSet<ChunkId>) -> bool {
        installed.contains(&id)
            && self.available.contains_key(&id)
            && self
                .wanted
                .get(&id)
                .is_some_and(|(usage, _)| usage.collision)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.input.take();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn desired(existing: &BTreeSet<ChunkId>, interest: Interests) -> BTreeMap<ChunkId, (Use, u32)> {
    let mut cells = BTreeMap::new();
    if let Some(center) = interest.camera {
        for (id, distance) in square(existing, center, 8) {
            let render = Some(match distance {
                0..=2 => Level::Near,
                3..=5 => Level::Medium,
                _ => Level::Far,
            });
            cells.insert(
                id,
                (
                    Use {
                        render,
                        collision: false,
                    },
                    distance,
                ),
            );
        }
    }
    for center in [interest.destination, interest.player]
        .into_iter()
        .flatten()
    {
        for (id, distance) in square(existing, center, 1) {
            let (usage, priority) = cells.entry(id).or_insert((Use::default(), u32::MAX));
            *priority = if usage.collision {
                (*priority).min(distance)
            } else {
                distance
            };
            usage.collision = true;
        }
    }
    cells
}

fn square(
    existing: &BTreeSet<ChunkId>,
    center: ChunkId,
    radius: i32,
) -> impl Iterator<Item = (ChunkId, u32)> {
    let x = center.x.saturating_sub(radius)..=center.x.saturating_add(radius);
    let z = center.z.saturating_sub(radius)..=center.z.saturating_add(radius);
    x.flat_map(move |x| z.clone().map(move |z| ChunkId { x, z }))
        .filter(|id| existing.contains(id))
        .map(move |id| (id, id.x.abs_diff(center.x).max(id.z.abs_diff(center.z))))
}
