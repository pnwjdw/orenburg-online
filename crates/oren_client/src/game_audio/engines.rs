use super::{GameAudio, read_text};
use crate::replication::{ClientWorld, VehicleFrame};
use bevy::prelude::{Res, ResMut, Resource};
use oren_audio::{EngineCatalog, EngineSound, EngineSource};
use oren_shared::{MAX_VEHICLE_ENGINE_SAMPLES, WorldSnapshot};
use std::{path::Path, time::Instant};

const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const EMPTY: EngineSource = EngineSource {
    id: 0,
    sound: EngineSound::Electric,
    position: [0.0; 3],
    rpm: 0.0,
    load: 0.0,
};

#[derive(Resource)]
pub(super) struct GameEngines {
    catalog: EngineCatalog,
    last_tick: Option<u64>,
}

pub(super) struct EngineBatch {
    pub observed: Instant,
    sources: [EngineSource; MAX_VEHICLE_ENGINE_SAMPLES],
    count: usize,
}

impl EngineBatch {
    fn from_snapshot(
        snapshot: &WorldSnapshot,
        presented: &VehicleFrame,
        catalog: &EngineCatalog,
    ) -> Self {
        let mut batch = Self {
            observed: Instant::now(),
            sources: [EMPTY; MAX_VEHICLE_ENGINE_SAMPLES],
            count: 0,
        };
        let sources = snapshot.vehicle_engines.iter().filter_map(|sample| {
            let car = snapshot.vehicles.get(usize::from(sample.vehicle_index))?;
            let sound = catalog.sound(&car.model, &car.model_sha256)?;
            let position = presented
                .0
                .iter()
                .find(|visible| visible.id == car.id)
                .map_or(car.pose.position, |visible| visible.pose.position);
            Some(EngineSource {
                id: car.id.get(),
                sound,
                position,
                rpm: f32::from(sample.rpm),
                load: f32::from(sample.load) / f32::from(u8::MAX),
            })
        });
        for (slot, source) in batch.sources.iter_mut().zip(sources) {
            *slot = source;
            batch.count += 1;
        }
        batch
    }

    pub(super) fn sources(&self) -> &[EngineSource] {
        &self.sources[..self.count]
    }
}

pub(super) fn initialize(root: &Path) -> Option<GameEngines> {
    let path = root.join("data/vehicles/stock-engine-audio.ron");
    let catalog = read_text(&path, MAX_CATALOG_BYTES)
        .map_err(|error| error.to_string())
        .and_then(|source| EngineCatalog::from_ron(&source).map_err(|error| error.to_string()));
    match catalog {
        Ok(catalog) => Some(GameEngines {
            catalog,
            last_tick: None,
        }),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "Профили двигателей недоступны");
            None
        }
    }
}

pub(super) fn publish(
    mut engines: Option<ResMut<GameEngines>>,
    world: Res<ClientWorld>,
    presented: Res<VehicleFrame>,
    audio: Option<Res<GameAudio>>,
) {
    let (Some(engines), Some(audio)) = (engines.as_deref_mut(), audio) else {
        return;
    };
    if world.disconnected.is_some() {
        return;
    }
    let Some(snapshot) = world.snapshots.latest() else {
        return;
    };
    if engines.last_tick == Some(snapshot.tick) {
        return;
    }
    let points = EngineBatch::from_snapshot(snapshot, &presented, &engines.catalog);
    if audio.pipe.engines(points) {
        engines.last_tick = Some(snapshot.tick);
    }
}
