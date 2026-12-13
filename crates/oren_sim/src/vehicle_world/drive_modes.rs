//! Authoritative chat requests for the current driver's installed powertrain.

use super::{Session, SimError, WorldVehicles, riding, vehicle_chassis::Powertrain};
use avian3d::prelude::LinearVelocity;
use bevy_ecs::prelude::*;
use oren_vehicles::DriveMode;

fn driver_body(world: &World) -> Result<Entity, SimError> {
    let actor = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("drive mode session"))?;
    let id = riding::driver_vehicle(world, actor)
        .ok_or_else(|| SimError::Gameplay("Сядьте за руль для управления приводом и ESC".into()))?;
    world
        .resource::<WorldVehicles>()
        .0
        .get(&id)
        .map(|car| car.entity)
        .ok_or(SimError::Invariant("driver powertrain vehicle"))
}

fn engine(world: &mut World, entity: Entity) -> Result<Mut<'_, Powertrain>, SimError> {
    world
        .get_mut::<Powertrain>(entity)
        .ok_or(SimError::Invariant("driver powertrain component"))
}

pub(crate) fn esc(world: &mut World) -> Result<String, SimError> {
    let entity = driver_body(world)?;
    let enabled = engine(world, entity)?
        .toggle_esc()
        .map_err(|message| SimError::Gameplay(message.into()))?;
    Ok(if enabled {
        "ESC включена"
    } else {
        "ESC выключена"
    }
    .into())
}

pub(crate) fn drive(world: &mut World, word: &str) -> Result<String, SimError> {
    let entity = driver_body(world)?;
    let mode = match word.to_lowercase().as_str() {
        "2h" | "rear" | "rwd" | "задний" => DriveMode::Rear,
        "4h" | "full" | "awd" | "полный" => DriveMode::Full,
        "4l" | "low" | "пониженный" => DriveMode::Low,
        _ => return Err(SimError::Gameplay("Укажите режим 2H, 4H или 4L".into())),
    };
    let speed = world
        .get::<LinearVelocity>(entity)
        .ok_or(SimError::Invariant("driver powertrain velocity"))?
        .0
        .length();
    engine(world, entity)?
        .select_drive(mode, speed)
        .map_err(|message| SimError::Gameplay(message.into()))?;
    Ok(format!("Режим привода {}", mode.label()))
}
