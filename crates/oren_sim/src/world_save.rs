//! World save (§5, §7): the player, interactive objects, every car with
//! its paint, parts, pose, doors, lamps and damage, and the clock, date and
//! weather. `/save` and `/load`, an autosave every five game-real minutes and
//! one when the host closes. The file is written to a temporary file and
//! swapped in, the previous generation stays as the backup, and a damaged
//! save never stops the game: the last whole generation is loaded instead.

use crate::{SimError, vehicle_world};
use bevy_ecs::prelude::{Resource, World};
use oren_interact::Object;
use oren_persist::{CopyKind, FileStorage, Storage, StorageKey, ValidatedBytes};
use oren_shared::{
    Validate, VehicleDamageState, VehicleLights, VehiclePanels, skins::SkinId,
    surfaces::is_world_position,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

mod objects;
mod player;

/// Save format version; older versions are migrated in `decode`.
pub(crate) const VERSION: u16 = 2;
const FILE: &str = "saves/world.json";
const LIMIT: usize = 8 * 1024 * 1024;
/// Five minutes of 60 Hz steps.
pub(crate) const AUTOSAVE_TICKS: u64 = 5 * 60 * 60;
const MAX_VEHICLES: usize = 64;

/// Where saves live, enabled by the host (client or headless server).
#[derive(Resource, Debug)]
pub(crate) struct WorldSaves {
    pub(crate) root: PathBuf,
    /// Tick of the next autosave.
    pub(crate) next_save_tick: u64,
    /// Continue the last session once the player first stands on the ground.
    pub(crate) resume_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedPlayer {
    pub(crate) position: [f32; 3],
    pub(crate) skin: SkinId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vitals: Option<player::Vitals>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SavedVehicle {
    pub(crate) model: String,
    pub(crate) paint: Option<[u8; 3]>,
    #[serde(default)]
    pub(crate) parts: Vec<String>,
    pub(crate) position: [f32; 3],
    pub(crate) rotation: [f32; 4],
    #[serde(default)]
    pub(crate) panels: VehiclePanels,
    #[serde(default)]
    pub(crate) lights: VehicleLights,
    #[serde(default)]
    pub(crate) cabin: oren_shared::VehicleCabin,
    #[serde(default)]
    pub(crate) damage: Option<VehicleDamageState>,
    /// Registration number; older saves get a fresh one.
    #[serde(default)]
    pub(crate) plate: String,
    /// Dirt and water on the body.
    #[serde(default)]
    pub(crate) grime: [u8; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorldSave {
    pub(crate) version: u16,
    pub(crate) environment: oren_env::Environment,
    pub(crate) player: Option<SavedPlayer>,
    pub(crate) vehicles: Vec<SavedVehicle>,
    /// Only v1 lacks this section. An explicit empty list in v2 is valid
    /// while the first tile of the object catalogue is still unloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    objects: Option<Vec<Object>>,
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|value| value.is_finite())
}

/// Parse and validate one generation. Unknown future versions are refused.
pub(crate) fn decode(bytes: &[u8]) -> Result<WorldSave, String> {
    let save: WorldSave = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if !matches!(save.version, 1 | VERSION) {
        return Err(format!("неизвестная версия сохранения {}", save.version));
    }
    let extended = save.version == VERSION;
    if extended != save.objects.is_some()
        || save
            .player
            .as_ref()
            .is_some_and(|p| p.vitals.is_some() != extended)
    {
        return Err("состав данных не соответствует версии сохранения".into());
    }
    if save.vehicles.len() > MAX_VEHICLES {
        return Err("слишком много машин в сохранении".into());
    }
    if let Some(player) = &save.player
        && (!is_world_position(player.position)
            || player.vitals.is_some_and(|values| !values.valid()))
    {
        return Err("недопустимое состояние игрока".into());
    }
    for vehicle in &save.vehicles {
        let length = vehicle
            .rotation
            .iter()
            .map(|value| value * value)
            .sum::<f32>();
        if !is_world_position(vehicle.position)
            || !finite(&vehicle.rotation)
            || (length - 1.0).abs() > 0.01
            || !vehicle.lights.valid()
            || !vehicle.cabin.valid()
            || vehicle
                .damage
                .as_ref()
                .is_some_and(|damage| damage.pull_mrad == i16::MIN || damage.validate().is_err())
            || !oren_shared::valid_plate(&vehicle.plate)
            || vehicle.model.is_empty()
            || vehicle.parts.len() > 32
        {
            return Err(format!("недопустимая машина {}", vehicle.model));
        }
    }
    objects::validate(&save)?;
    Ok(save)
}

/// Recheck against the *current* stock models before touching any live state
/// and before allowing the primary to displace a known good backup.
fn checked(world: &World, bytes: &[u8]) -> Result<WorldSave, String> {
    let save = decode(bytes)?;
    vehicle_world::check_models(world, &save.vehicles).map_err(|error| error.to_string())?;
    objects::check_beds(world, &save).map_err(|error| error.to_string())?;
    Ok(save)
}

/// Write `save` atomically under `root`, keeping the previous whole
/// generation as the backup.
fn write(world: &World, root: &std::path::Path, save: &WorldSave) -> Result<(), SimError> {
    let failed = |error: String| SimError::Gameplay(format!("Сохранение не записано: {error}"));
    let mut storage = FileStorage::open(root).map_err(|error| failed(error.to_string()))?;
    let key = StorageKey::new(FILE).map_err(|error| failed(error.to_string()))?;
    let bytes = serde_json::to_vec_pretty(save).map_err(|error| failed(error.to_string()))?;
    if bytes.len() > LIMIT {
        return Err(failed("превышен размер файла".into()));
    }
    let validate = |bytes: &[u8]| checked(world, bytes).map(|_| ());
    let current =
        ValidatedBytes::new(bytes, validate).map_err(|error| failed(error.to_string()))?;
    let previous = storage
        .read(&key, CopyKind::Primary, LIMIT)
        .ok()
        .flatten()
        .and_then(|bytes| ValidatedBytes::new(bytes, validate).ok());
    storage
        .commit(&key, &current, previous.as_ref())
        .map_err(|error| failed(error.to_string()))
}

/// Read the newest whole generation: the primary, else the backup.
fn read(world: &World, root: &std::path::Path) -> Result<(WorldSave, CopyKind), SimError> {
    let storage = FileStorage::open(root)
        .map_err(|error| SimError::Gameplay(format!("Сохранение недоступно: {error}")))?;
    let key = StorageKey::new(FILE)
        .map_err(|error| SimError::Gameplay(format!("Сохранение недоступно: {error}")))?;
    let mut problems = Vec::new();
    for copy in [CopyKind::Primary, CopyKind::Backup] {
        match storage.read(&key, copy, LIMIT) {
            Ok(Some(bytes)) => match checked(world, &bytes) {
                Ok(save) => return Ok((save, copy)),
                Err(error) => problems.push(error),
            },
            Ok(None) => {}
            Err(error) => problems.push(error.to_string()),
        }
    }
    Err(SimError::Gameplay(if problems.is_empty() {
        "Сохранения ещё нет: используйте /save".into()
    } else {
        format!("Сохранение повреждено: {}", problems.join("; "))
    }))
}

/// Gather the current world.
pub(crate) fn capture(world: &World) -> Result<WorldSave, SimError> {
    let environment = world.resource::<oren_env::Environment>().clone();
    let actor = world.resource::<crate::Session>().player;
    let player = actor
        .and_then(|entity| {
            world
                .get::<crate::AuthoritativePlayer>(entity)
                .map(|p| (entity, p))
        })
        .map(|(entity, player)| {
            let snapshot = &player.snapshot;
            SavedPlayer {
                // Saved while driving: restored on foot beside the car.
                position: vehicle_world::beside_seated_car(world, entity)
                    .unwrap_or_else(|| player::standing_position(snapshot)),
                skin: snapshot.skin,
                vitals: Some(player::Vitals::from_snapshot(
                    snapshot,
                    world
                        .get::<oren_characters::sim::CharacterMotor>(entity)
                        .map_or(1., |m| m.oxygen()),
                )),
            }
        });
    Ok(WorldSave {
        version: VERSION,
        environment,
        player,
        vehicles: vehicle_world::saved_vehicles(world)?,
        objects: Some(objects::capture(world)?),
    })
}

/// `/save`.
pub(crate) fn save(world: &mut World) -> Result<String, SimError> {
    if pending(world) {
        return Err(SimError::Gameplay(
            "Дождитесь загрузки сохранённого мира".into(),
        ));
    }
    let tick = world.resource::<oren_env::Environment>().tick();
    let root = world
        .get_resource::<WorldSaves>()
        .map(|saves| saves.root.clone())
        .ok_or_else(|| SimError::Gameplay("Сохранения в этом режиме выключены".into()))?;
    let save = capture(world)?;
    write(world, &root, &save)?;
    if let Some(mut saves) = world.get_resource_mut::<WorldSaves>() {
        saves.next_save_tick = tick + AUTOSAVE_TICKS;
    }
    Ok(format!(
        "Мир сохранён: машин {}, время {:02}:{:02}",
        save.vehicles.len(),
        save.environment.hour() as u32,
        ((save.environment.hour() * 60.0) as u32) % 60
    ))
}

/// `/load`.
pub(crate) fn load(world: &mut World) -> Result<String, SimError> {
    let root = world
        .get_resource::<WorldSaves>()
        .map(|saves| saves.root.clone())
        .ok_or_else(|| SimError::Gameplay("Сохранения в этом режиме выключены".into()))?;
    if crate::vehicle_world::riding::player_in_vehicle(world) {
        return Err(SimError::Gameplay(
            "Выйдите из машины перед загрузкой".into(),
        ));
    }
    if pending(world) {
        return Err(SimError::Gameplay("Уже загружается сохранённый мир".into()));
    }
    if world.contains_resource::<crate::map_collision::runtime::places::MapPlaces>()
        && crate::interactions::busy(world)
    {
        return Err(SimError::Gameplay(
            "Перед загрузкой оставьте груз или встаньте со скамейки".into(),
        ));
    }
    let (save, copy) = read(world, &root)?;
    let cars = save.vehicles.len();
    let delayed = apply(world, save)?;
    Ok(match copy {
        CopyKind::Backup if delayed => {
            format!("Основное сохранение повреждено, загружается резервная копия: машин {cars}")
        }
        CopyKind::Backup => {
            format!("Основное сохранение повреждено, загружена резервная копия: машин {cars}")
        }
        _ if delayed => format!("Загружается мир: машин {cars}"),
        _ => format!("Мир загружен: машин {cars}"),
    })
}

/// Delay the entire generation together with the cars. A rejected transfer
/// must not leave the old player with new objects or a different clock.
#[derive(Resource, Debug, Default)]
pub(crate) struct PendingVehicles(Option<WorldSave>);

pub(crate) fn restoring_water(world: &World) -> bool {
    world
        .get_resource::<PendingVehicles>()
        .and_then(|p| p.0.as_ref())
        .and_then(|save| save.player.as_ref())
        .and_then(|p| p.vitals)
        .is_some_and(|v| v.water)
}

pub(crate) fn pending(world: &World) -> bool {
    world
        .get_resource::<PendingVehicles>()
        .is_some_and(|p| p.0.is_some())
}

pub(crate) fn cancel_pending(world: &mut World) {
    if let Some(mut pending) = world.get_resource_mut::<PendingVehicles>() {
        pending.0 = None;
    }
}

/// Replace the world's cars, clock, weather and player with a save.
fn apply(world: &mut World, save: WorldSave) -> Result<bool, SimError> {
    if let Some(player) = &save.player {
        if crate::map_travel::queue_saved(world, player.position)? {
            world.insert_resource(PendingVehicles(Some(save)));
            return Ok(true);
        }
        crate::restore_saved_player(world, player)?;
    }
    install(world, save)?;
    Ok(false)
}

fn install(world: &mut World, save: WorldSave) -> Result<(), SimError> {
    vehicle_world::replace_all(world, &save.vehicles)?;
    if let Some(player) = save.player {
        player::restore(world, player)?;
    }
    objects::restore(world, save.objects.unwrap_or_default())?;
    world
        .resource_mut::<oren_env::Environment>()
        .resume_from(save.environment);
    Ok(())
}

/// Place saved cars once the player's transfer has finished.
pub(crate) fn finish_pending(world: &mut World) -> Result<(), SimError> {
    if !crate::map_travel::idle(world) || world.resource::<crate::Session>().closing {
        return Ok(());
    }
    let Some(save) = world
        .get_resource_mut::<PendingVehicles>()
        .and_then(|mut pending| pending.0.take())
    else {
        return Ok(());
    };
    install(world, save)
}

/// Continue the previous session at startup, once, when the player first
/// stands on the ground. No save yet is not an error.
pub(crate) fn resume(world: &mut World) -> Option<String> {
    let pending = world
        .get_resource::<WorldSaves>()
        .is_some_and(|saves| saves.resume_pending);
    if !pending || !crate::map_travel::idle(world) {
        return None;
    }
    let grounded = world
        .resource::<crate::Session>()
        .player
        .and_then(|entity| world.get::<crate::AuthoritativePlayer>(entity))
        .is_some_and(|player| player.snapshot.grounded);
    if !grounded {
        return None;
    }
    let root = {
        let mut saves = world.get_resource_mut::<WorldSaves>()?;
        saves.resume_pending = false;
        saves.root.clone()
    };
    if !root.join(FILE).is_file() && !root.join(format!("{FILE}.bak")).is_file() {
        return None;
    }
    Some(match load(world) {
        Ok(text) => format!("Продолжение прошлой игры. {text}"),
        Err(error) => format!("Прошлая игра не загружена: {error}"),
    })
}

/// Autosave every five minutes; a failure is reported once and retried later.
pub(crate) fn autosave(world: &mut World) -> Option<String> {
    let tick = world.resource::<oren_env::Environment>().tick();
    let due = world
        .get_resource::<WorldSaves>()
        .is_some_and(|saves| tick >= saves.next_save_tick);
    if !due || pending(world) {
        return None;
    }
    if let Some(mut saves) = world.get_resource_mut::<WorldSaves>() {
        saves.next_save_tick = tick + AUTOSAVE_TICKS;
    }
    save(world).err().map(|error| error.to_string())
}
