//! Wire identities are session-local. A save uses player slot 1 and
//! one-based positions in its own vehicle list, even for identical models.
use super::{SimError, World, WorldSave, is_world_position, vehicle_world};
use crate::{AuthoritativePlayer, Definitions, Session, interactions};
use oren_interact::{Object, Support};
use oren_vehicles::VehicleId;

const PLAYER_SLOT: u64 = 1;

fn index(slot: u64) -> Option<usize> {
    usize::try_from(slot.checked_sub(1)?).ok()
}

pub(super) fn validate(save: &WorldSave) -> Result<(), String> {
    let items = save.objects.as_deref().unwrap_or_default();
    if !oren_interact::validate(items) {
        return Err("недопустимые или повторяющиеся предметы".into());
    }
    if !interactions::cargo_clear(items) {
        return Err("предметы в кузове пересекаются".into());
    }
    for item in items {
        let linked = match item.support {
            Support::Ground => true,
            Support::Held { player } | Support::Seated { player } => {
                player == PLAYER_SLOT && save.player.is_some()
            }
            Support::Bed { vehicle, .. } => index(vehicle).is_some_and(|i| i < save.vehicles.len()),
        };
        if !linked || !is_world_position(item.position) {
            return Err(format!("недопустимое положение предмета №{}", item.id));
        }
    }
    Ok(())
}

/// Check the same physical shell as interactions::replace, before replacing
/// the player's cars. A model change must never strand a parcel in mid-air.
pub(super) fn check_beds(world: &World, save: &WorldSave) -> Result<(), SimError> {
    for item in save.objects.as_deref().unwrap_or_default() {
        let Support::Bed { vehicle, .. } = item.support else {
            continue;
        };
        let saved = index(vehicle)
            .and_then(|i| save.vehicles.get(i))
            .ok_or(SimError::Invariant("cargo vehicle slot"))?;
        let id = VehicleId::new(&saved.model)
            .map_err(|error| SimError::Gameplay(format!("Сохранение: {error}")))?;
        let stock = vehicle_world::stock_definition(world, &id)?;
        let shape = vehicle_world::cargo_bed::shape_for_stock(
            &stock,
            world.resource::<Definitions>().cargo_beds.as_ref(),
        )?;
        let [lo, hi] = stock.body_bounds;
        let centre = std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5);
        if !interactions::valid_load_bed(item, shape, centre) {
            return Err(SimError::Gameplay(format!(
                "Предмет №{} не помещается в кузов {}",
                item.id, saved.model
            )));
        }
    }
    Ok(())
}

fn actor(world: &World) -> Option<u64> {
    world
        .resource::<Session>()
        .player
        .and_then(|entity| world.get::<AuthoritativePlayer>(entity))
        .map(|player| player.snapshot.identity.entity.get())
}

fn vehicles(world: &World, items: &[Object]) -> Result<Vec<u64>, SimError> {
    if !items
        .iter()
        .any(|item| matches!(item.support, Support::Bed { .. }))
    {
        return Ok(Vec::new());
    }
    // Both snapshots and saved_vehicles enumerate WorldVehicles in NetId
    // order. replace_all creates the cars in that order with fresh IDs.
    Ok(vehicle_world::snapshots(world, &mut Vec::new())?
        .into_iter()
        .map(|car| car.id.get())
        .collect())
}

pub(super) fn capture(world: &World) -> Result<Vec<Object>, SimError> {
    let mut items = interactions::snapshot(world);
    let cars = vehicles(world, &items)?;
    for item in &mut items {
        match &mut item.support {
            Support::Ground => {}
            Support::Held { player } | Support::Seated { player } => {
                if Some(*player) != actor(world) {
                    return Err(SimError::Gameplay("Не найден владелец предмета".into()));
                }
                *player = PLAYER_SLOT;
            }
            Support::Bed { vehicle, .. } => {
                let i = cars
                    .iter()
                    .position(|id| *id == *vehicle)
                    .ok_or_else(|| SimError::Gameplay("Машина с грузом уже удалена".into()))?;
                *vehicle = i as u64 + 1;
            }
        }
    }
    Ok(items)
}

pub(super) fn restore(world: &mut World, mut items: Vec<Object>) -> Result<(), SimError> {
    let cars = vehicles(world, &items)?;
    for item in &mut items {
        match &mut item.support {
            Support::Ground => {}
            Support::Held { player } | Support::Seated { player } => {
                *player = actor(world).ok_or(SimError::Invariant("saved object owner"))?;
            }
            Support::Bed { vehicle, .. } => {
                *vehicle = *index(*vehicle)
                    .and_then(|i| cars.get(i))
                    .ok_or(SimError::Invariant("restored vehicle slot"))?;
            }
        }
    }
    interactions::replace(world, items)
}
