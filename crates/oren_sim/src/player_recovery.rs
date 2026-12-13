//! Recovery affects the existing authoritative actor, retaining its identity, appearance and loadout.
use crate::{
    AuthoritativePlayer, Definitions, Session, SimError,
    arena::InstalledArena,
    emit,
    map_collision::runtime::recovery,
    map_travel,
    vehicle_world::{self, riding},
};
use avian3d::prelude::{LinearVelocity, Position};
use bevy_ecs::prelude::*;
use bevy_math::Vec3;
use oren_characters::sim::{CharacterDefinition, CharacterMotor, MotorInput};
use oren_chat::sim::{ArgumentValue, ParsedCommand};
use oren_shared::{ClientUiEffect, GameEvent, PlayerInput, ServerMessage};

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Messages {
    vitals: String,
    busy: String,
    no_space: String,
    driver_only: String,
    recovered: String,
    vehicle: String,
    respawn: String,
    hospital: String,
    arrived: String,
}

// Older external string tables have no recovery section.
impl Default for Messages {
    fn default() -> Self {
        Self {
            vitals: "Здоровье {hp} из 100, броня {armour} из 100.".into(),
            busy: "Дождитесь окончания переноса по карте.".into(),
            no_space: "Поблизости нет свободного места с надёжной опорой.".into(),
            driver_only: "Вернуть машину на дорогу может только водитель.".into(),
            recovered: "Вы на безопасном участке. Здоровье и броня сохранены.".into(),
            vehicle: "Машина снова на колёсах. Можно ехать.".into(),
            respawn: "Персонаж возродился.".into(),
            hospital: "Готовится возрождение у ближайшей больницы.".into(),
            arrived: "Вы возродились рядом с больницей.".into(),
        }
    }
}

impl Messages {
    pub(crate) fn validate(&self) -> Result<(), SimError> {
        for text in [
            &self.vitals,
            &self.busy,
            &self.no_space,
            &self.driver_only,
            &self.recovered,
            &self.vehicle,
            &self.respawn,
            &self.hospital,
            &self.arrived,
        ] {
            if text.trim().is_empty()
                || text.chars().count() > 512
                || text.chars().any(char::is_control)
            {
                return Err(SimError::Definition("сообщения о возрождении".into()));
            }
        }
        oren_shared::text::validate_template(&self.vitals, &[("hp", 12), ("armour", 12)], 1024)
            .map_err(|error| SimError::Definition(error.to_string()))
    }
}

fn strings(world: &World) -> &Messages {
    &world.resource::<Definitions>().strings.recovery
}

#[derive(Resource)]
pub(crate) struct Recovery {
    hospitals: Vec<[f32; 2]>,
    retry: Option<u64>,
}

impl Recovery {
    pub(crate) fn new(hospitals: Vec<[f32; 2]>) -> Self {
        Self {
            hospitals,
            retry: None,
        }
    }

    fn nearest(&self, origin: Vec3) -> Option<[f32; 2]> {
        let distance = |[x, z]: [f32; 2]| (x - origin.x).hypot(z - origin.z);
        self.hospitals
            .iter()
            .copied()
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
    }
}

fn actor(world: &World) -> Result<Entity, SimError> {
    world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("recovery actor"))
}

fn ready(world: &World) -> Result<(), SimError> {
    if !map_travel::idle(world) {
        return Err(SimError::Gameplay(strings(world).busy.clone()));
    }
    Ok(())
}

fn set(world: &mut World, command: &ParsedCommand, hp: bool) -> Result<String, SimError> {
    let [ArgumentValue::Integer(value)] = command.arguments() else {
        return Err(SimError::Invariant("vitals integer"));
    };
    if !(0..=100).contains(value) {
        return Err(SimError::Gameplay(
            "Значение должно быть от 0 до 100.".into(),
        ));
    }
    if hp && *value == 0 {
        return respawn(world, command);
    }
    ready(world)?;
    let id = actor(world)?;
    let value = *value as f32;
    let (health, armour) = riding::edit_vitals(world, id, hp, value)?;
    let mut player = world
        .get_mut::<AuthoritativePlayer>(id)
        .ok_or(SimError::Invariant("vitals actor"))?;
    player.snapshot.health = health;
    player.snapshot.armour = armour;
    Ok(oren_shared::text::render(
        &strings(world).vitals,
        &[
            ("hp", &format!("{health:.0}")),
            ("armour", &format!("{armour:.0}")),
        ],
    ))
}

pub(crate) fn hp(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    set(world, command, true)
}

pub(crate) fn armour(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    set(world, command, false)
}

fn stop_gesture(world: &mut World) {
    emit(
        world,
        ServerMessage::Event(GameEvent::UiEffect {
            effect: ClientUiEffect::StopGesture,
        }),
    );
}

fn neutral(player: &mut AuthoritativePlayer) {
    player.input = PlayerInput {
        view_yaw: player.input.view_yaw,
        view_pitch: player.input.view_pitch,
        ..Default::default()
    };
    player.pressed_inputs = Default::default();
    player.route_surface = None;
}

fn place(world: &mut World, id: Entity, centre: Vec3, revive: bool) -> Result<(), SimError> {
    let definition = world.resource::<CharacterDefinition>();
    let capsule = definition.capsule(false)?;
    let height = definition.height;
    let initial = &world.resource::<Definitions>().initial;
    let motor = if revive {
        CharacterMotor::new(100.0, initial.initial_armour, initial.spawn_yaw)?
    } else {
        let mut motor = world
            .get::<CharacterMotor>(id)
            .ok_or(SimError::Invariant("recovery motor"))?
            .clone();
        motor.finish_map_relocation();
        motor
    };
    let state = motor.state();
    riding::remove_for_respawn(world, id)?;
    let mut player = world
        .get_mut::<AuthoritativePlayer>(id)
        .ok_or(SimError::Invariant("recovery player"))?;
    neutral(&mut player);
    player.snapshot.position = centre.to_array();
    player.snapshot.water = None;
    player.snapshot.body_yaw = state.body_yaw;
    player.snapshot.velocity = [0.0; 3];
    player.snapshot.health = state.health;
    player.snapshot.armour = state.armour;
    player.snapshot.crouched = false;
    player.snapshot.stamina = state.stamina;
    player.snapshot.capsule_height = height;
    player.snapshot.grounded = false;
    player.snapshot.ground_support = None;
    player.snapshot.low_ledge = None;
    let intent = player.input;
    world.entity_mut(id).insert((
        motor,
        capsule,
        Position(centre),
        LinearVelocity(Vec3::ZERO),
        MotorInput {
            intent,
            jump_pressed: false,
        },
    ));
    Ok(())
}

fn current(world: &World, id: Entity) -> Result<Vec3, SimError> {
    world
        .get::<Position>(id)
        .map(|pos| pos.0)
        .ok_or(SimError::Invariant("recovery position"))
}

fn local(world: &mut World, id: Entity, revive: bool) -> Result<(), SimError> {
    let spawn = Vec3::from_array(world.resource::<Definitions>().initial.spawn_position);
    let origin = if revive && world.contains_resource::<InstalledArena>() {
        spawn
    } else {
        current(world, id)?
    };
    let centre = recovery::pedestrian(world, id, origin, spawn)?
        .ok_or_else(|| SimError::Gameplay(strings(world).no_space.clone()))?;
    place(world, id, centre, revive)
}

fn revive(world: &mut World) -> Result<String, SimError> {
    ready(world)?;
    let id = actor(world)?;
    crate::interactions::release(world, id)?;
    let origin = current(world, id)?;
    if !world.contains_resource::<InstalledArena>()
        && let Some(hospital) = world.resource::<Recovery>().nearest(origin)
    {
        // A passenger has no live pedestrian capsule. Rebuild it on dry ground before streaming.
        if riding::approaching_or_seated(world, id) {
            local(world, id, true)?;
        }
        map_travel::queue_respawn(world, hospital)?;
        Ok(strings(world).hospital.clone())
    } else {
        local(world, id, true)?;
        Ok(strings(world).respawn.clone())
    }
}

pub(crate) fn hospital_complete(world: &mut World, arrived: bool) -> Result<String, SimError> {
    let id = actor(world)?;
    if arrived {
        let centre = current(world, id)?;
        place(world, id, centre, true)?;
        Ok(strings(world).arrived.clone())
    } else {
        local(world, id, true)?;
        Ok(strings(world).respawn.clone())
    }
}

pub(crate) fn respawn(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let message = revive(world)?;
    stop_gesture(world);
    Ok(message)
}

fn rescue(world: &mut World, id: Entity) -> Result<String, SimError> {
    ready(world)?;
    crate::interactions::release(world, id)?;
    if let Some(car) = riding::seated_vehicle(world, id) {
        if riding::driver_vehicle(world, id) != Some(car) {
            return Err(SimError::Gameplay(strings(world).driver_only.clone()));
        }
        if !vehicle_world::recover_vehicle(world, car)? {
            return Err(SimError::Gameplay(strings(world).no_space.clone()));
        }
        if let Some(mut player) = world.get_mut::<AuthoritativePlayer>(id) {
            neutral(&mut player);
        }
        Ok(strings(world).vehicle.clone())
    } else {
        local(world, id, false)?;
        Ok(strings(world).recovered.clone())
    }
}

pub(crate) fn unstuck(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let id = actor(world)?;
    let message = rescue(world, id)?;
    stop_gesture(world);
    Ok(message)
}

/// Recover lethal falls after three seconds. A sub-floor escape retries at most once per second.
pub(crate) fn after_step(world: &mut World) -> Result<(), SimError> {
    if !map_travel::idle(world) || world.resource::<Session>().closing {
        return Ok(());
    }
    let Some(id) = world.resource::<Session>().player else {
        return Ok(());
    };
    let player = &world
        .get::<AuthoritativePlayer>(id)
        .ok_or(SimError::Invariant("recovery actor"))?
        .snapshot;
    let dead = player.health <= 0.0;
    let below = player.position[1] < -12.0 && !player.grounded && player.water.is_none();
    let tick = world.resource::<oren_env::Environment>().tick();
    let mut recovery = world.resource_mut::<Recovery>();
    if !dead && !below {
        recovery.retry = None;
        return Ok(());
    }
    let now = if dead { tick.saturating_add(180) } else { tick };
    if tick < *recovery.retry.get_or_insert(now) {
        return Ok(());
    }
    recovery.retry = Some(tick.saturating_add(60));
    let attempt = if dead {
        revive(world)
    } else {
        rescue(world, id)
    };
    match attempt {
        Ok(message) => {
            stop_gesture(world);
            crate::system_line(world, message);
        }
        Err(SimError::Gameplay(_)) => {}
        Err(error) => return Err(error),
    }
    Ok(())
}
