//! Reliable map clicks admitted from the character's authoritative fixed-step state.

use crate::{
    AuthoritativePlayer, MapTravelStatus, Session, SimError, Simulation, emit,
    map_collision::runtime::places::MapPlaces, system_line,
};
use bevy_ecs::prelude::*;
use oren_characters::sim::CharacterMotor;
use oren_chat::sim::{ArgumentValue, ParsedCommand};
use oren_shared::{
    MAX_MAP_TRAVEL_REASON_CHARACTERS, MapTravelOutcome, MapTravelReply, MapTravelRequest,
    Permission, PlayerInput, ServerMessage,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Feedback {
    Map(u64),
    Command,
    Respawn,
}

/// Only the authoritative recovery command can request a destination without prior support.
pub(crate) fn queue_respawn(world: &mut World, xz: [f32; 2]) -> Result<(), SimError> {
    let mut queue = world.resource_mut::<MapTravelQueue>();
    if queue.has_transfer() {
        return Err(SimError::Gameplay("Уже готовится перенос по карте".into()));
    }
    queue.queued = Some(Travel {
        xz,
        exact_y: None,
        feedback: Feedback::Respawn,
    });
    Ok(())
}

pub(crate) fn respawning(world: &World) -> bool {
    world
        .get_resource::<MapTravelQueue>()
        .is_some_and(|queue| queue.active == Some(Feedback::Respawn))
}

fn finish_respawn(world: &mut World, arrived: bool) {
    let text = crate::player_recovery::hospital_complete(world, arrived)
        .unwrap_or_else(|error| error.to_string());
    system_line(world, text);
}

struct Travel {
    xz: [f32; 2],
    exact_y: Option<f32>,
    feedback: Feedback,
}

#[derive(Default, Resource)]
pub(super) struct MapTravelQueue {
    last_sequence: u64,
    queued: Option<Travel>,
    active: Option<Feedback>,
}

impl MapTravelQueue {
    fn has_transfer(&self) -> bool {
        self.active.is_some() || self.queued.is_some()
    }
}

/// Queue the player's return to a saved point on the streamed map. Returns
/// false in the arena, where the caller moves the player directly.
pub(crate) fn queue_saved(world: &mut World, position: [f32; 3]) -> Result<bool, SimError> {
    if !world.contains_resource::<MapPlaces>() {
        return Ok(false);
    }
    let mut queue = world.resource_mut::<MapTravelQueue>();
    if queue.has_transfer() {
        return Err(SimError::Gameplay("Уже готовится перенос по карте".into()));
    }
    queue.queued = Some(Travel {
        xz: [position[0], position[2]],
        exact_y: Some(position[1]),
        feedback: Feedback::Command,
    });
    Ok(true)
}

/// No transfer is queued or running.
pub(crate) fn idle(world: &World) -> bool {
    world
        .get_resource::<MapTravelQueue>()
        .is_none_or(|queue| !queue.has_transfer())
}

pub(super) fn places(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let catalog = world.get_resource::<MapPlaces>();
    Ok(catalog.map_or_else(
        || "Для этой карты нет известных мест.".into(),
        MapPlaces::summary,
    ))
}

pub(super) fn teleport(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let [ArgumentValue::Text(text)] = command.arguments() else {
        return Err(SimError::Invariant("teleport text argument"));
    };
    let catalog = world
        .get_resource::<MapPlaces>()
        .ok_or_else(|| SimError::Gameplay("Потоковая карта ещё не открыта".into()))?;
    let mut words = text.split_whitespace();
    let coordinates = match (words.next(), words.next(), words.next(), words.next()) {
        (Some(x), Some(y), Some(z), None) => match [x, y, z].map(str::parse::<f32>) {
            [Ok(x), Ok(y), Ok(z)] => Some([x, y, z]),
            _ => None,
        },
        _ => None,
    };
    let (xz, exact_y) = if let Some([x, y, z]) = coordinates {
        if !oren_shared::surfaces::is_world_position([x, y, z]) {
            return Err(SimError::Gameplay(
                "Координаты переноса выходят за границы мира".into(),
            ));
        }
        ([x, z], Some(y))
    } else {
        let place = catalog.resolve(text).ok_or_else(|| {
            SimError::Gameplay("Укажите название из /places или координаты X Y Z".into())
        })?;
        (place.spawn_xz(), None)
    };
    pedestrian_grounded(world)?;
    let mut queue = world.resource_mut::<MapTravelQueue>();
    if queue.has_transfer() {
        return Err(SimError::Gameplay("Уже готовится перенос по карте".into()));
    }
    queue.queued = Some(Travel {
        xz,
        exact_y,
        feedback: Feedback::Command,
    });
    Ok("Готовится перенос по карте.".into())
}

pub(super) fn waiting(world: &World) -> bool {
    world
        .get_resource::<MapTravelQueue>()
        .is_some_and(|queue| queue.active.is_some())
}

pub(super) fn receive(world: &mut World, request: MapTravelRequest) {
    {
        let mut queue = world.resource_mut::<MapTravelQueue>();
        if request.sequence <= queue.last_sequence {
            return;
        }
        queue.last_sequence = request.sequence;
    }
    let actor = world
        .resource::<Session>()
        .player
        .and_then(|entity| world.get::<AuthoritativePlayer>(entity));
    let refusal = match actor {
        None => Some("Игрок ещё не вошёл в карту"),
        Some(player) if player.snapshot.identity.permission != Permission::Dev => {
            Some("Для переноса по карте нужны права разработчика")
        }
        Some(_) => {
            let mut queue = world.resource_mut::<MapTravelQueue>();
            if queue.has_transfer() {
                Some("Уже готовится перенос по карте")
            } else {
                queue.queued = Some(Travel {
                    xz: request.target_xz,
                    exact_y: None,
                    feedback: Feedback::Map(request.sequence),
                });
                None
            }
        }
    };
    if let Some(reason) = refusal {
        reject(world, request.sequence, reason);
    }
}

pub(super) fn start_queued(sim: &mut Simulation) {
    let world = sim.app.world_mut();
    let request = world.resource_mut::<MapTravelQueue>().queued.take();
    let Some(request) = request else { return };
    if world.resource::<Session>().closing {
        return;
    }
    let allowed = if request.feedback == Feedback::Respawn
        || (request.feedback == Feedback::Command && crate::world_save::pending(world))
    {
        Ok(())
    } else {
        pedestrian_grounded(world)
    };
    let result = allowed.and_then(|()| sim.request_map_travel_at(request.xz, request.exact_y));
    let world = sim.app.world_mut();
    match result {
        Ok(()) => {
            world.resource_mut::<MapTravelQueue>().active = Some(request.feedback);
            neutral(world);
            if let Feedback::Map(sequence) = request.feedback {
                reply(world, sequence, MapTravelOutcome::Preparing);
            }
        }
        Err(error) => reject_travel(world, request.feedback, &error.to_string()),
    }
}

fn pedestrian_grounded(world: &World) -> Result<(), SimError> {
    if crate::interactions::busy(world) {
        return Err(SimError::Gameplay(
            "Сначала оставьте груз или встаньте со скамейки".into(),
        ));
    }
    let actor = world
        .resource::<Session>()
        .player
        .ok_or_else(|| SimError::Gameplay("Игрок ещё не вошёл в карту".into()))?;
    if crate::vehicle_world::riding::approaching_or_seated(world, actor) {
        return Err(SimError::Gameplay("Сначала выйдите из машины".into()));
    }
    let player = world
        .get::<AuthoritativePlayer>(actor)
        .ok_or(SimError::Invariant("map travel actor"))?;
    let state = world
        .get::<CharacterMotor>(actor)
        .ok_or_else(|| SimError::Gameplay("Для переноса игрок должен быть пешком".into()))?
        .state();
    if state.health <= 0.0 {
        return Err(SimError::Gameplay(
            "Перенос доступен живому персонажу".into(),
        ));
    }
    if !state.grounded || player.snapshot.low_ledge.is_some() {
        return Err(SimError::Gameplay(
            "Сначала дождитесь устойчивой опоры на земле".into(),
        ));
    }
    if !state.ground_support_entity.is_some_and(|entity| {
        world
            .get::<crate::map_collision::MapTerrain>(entity)
            .is_some()
    }) {
        return Err(SimError::Gameplay(
            "Сначала встаньте на поверхность игровой карты".into(),
        ));
    }
    Ok(())
}

pub(super) fn complete(world: &mut World, status: &MapTravelStatus) {
    if matches!(status, MapTravelStatus::Waiting) {
        return;
    }
    let feedback = world.resource_mut::<MapTravelQueue>().active.take();
    let Some(feedback) = feedback else { return };
    neutral(world);
    match status {
        MapTravelStatus::Arrived(arrival) => match feedback {
            Feedback::Map(sequence) => reply(
                world,
                sequence,
                MapTravelOutcome::Arrived {
                    position: arrival.position,
                },
            ),
            Feedback::Command => system_line(world, "Перенос завершён.".into()),
            Feedback::Respawn => finish_respawn(world, true),
        },
        MapTravelStatus::Rejected(reason) => reject_travel(world, feedback, reason),
        MapTravelStatus::Waiting => {}
    }
}

fn reject_travel(world: &mut World, feedback: Feedback, reason: &str) {
    if matches!(feedback, Feedback::Command) {
        crate::world_save::cancel_pending(world);
    }
    match feedback {
        Feedback::Map(sequence) => reject(world, sequence, reason),
        Feedback::Respawn => finish_respawn(world, false),
        Feedback::Command => {
            let detail: String = reason
                .chars()
                .filter(|character| !character.is_control())
                .take(MAX_MAP_TRAVEL_REASON_CHARACTERS)
                .collect();
            system_line(world, format!("Перенос отклонён. {}", detail.trim()));
        }
    }
}

fn neutral(world: &mut World) {
    if let Some(actor) = world.resource::<Session>().player
        && let Some(mut player) = world.get_mut::<AuthoritativePlayer>(actor)
    {
        player.input = PlayerInput {
            view_yaw: player.input.view_yaw,
            view_pitch: player.input.view_pitch,
            ..Default::default()
        };
        player.pressed_inputs = Default::default();
    }
}

fn reply(world: &mut World, sequence: u64, outcome: MapTravelOutcome) {
    emit(
        world,
        ServerMessage::MapTravel(MapTravelReply { sequence, outcome }),
    );
}

fn reject(world: &mut World, sequence: u64, reason: &str) {
    let reason: String = reason
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_MAP_TRAVEL_REASON_CHARACTERS)
        .collect();
    let reason = reason.trim();
    reply(
        world,
        sequence,
        MapTravelOutcome::Rejected {
            reason: if reason.is_empty() {
                "Перенос по карте отклонён".into()
            } else {
                reason.into()
            },
        },
    );
}
