//! Server-owned approaches, front seats and driving controls.

use super::front_seat::{self, Access, CabinPose, FrontSeat, SeatApproach, StandingPlayer};
use super::{
    AuthoritativePlayer, PlacedVehicle, Session, SimError, WorldVehicles, vehicle_chassis,
};
use avian3d::prelude::{AngularVelocity, Collider, LinearVelocity, Position, Rotation};
use bevy_ecs::prelude::*;
use bevy_math::Vec3;
use oren_characters::sim::{CharacterDefinition, CharacterMotor, MotorInput};
use oren_shared::{NetId, PlayerId, PlayerInput, VehicleAction, VehicleInput, VehiclePanel};

const CLOSE_TO_DOOR: f32 = 0.13;
const APPROACH_LIMIT_TICKS: u64 = 180;

#[derive(Component)]
struct Approach {
    vehicle: NetId,
    seat: FrontSeat,
    until: u64,
    waypoint: Vec3,
}

#[derive(Component)]
struct Riding {
    vehicle: NetId,
    seat: FrontSeat,
    hip: Vec3,
    motor: CharacterMotor,
    capsule: Collider,
}

/// The session's player sits in or is boarding a car.
pub(crate) fn player_in_vehicle(world: &World) -> bool {
    world
        .resource::<crate::Session>()
        .player
        .is_some_and(|actor| approaching_or_seated(world, actor))
}

pub(crate) fn approaching_or_seated(world: &World, actor: Entity) -> bool {
    world.get::<Approach>(actor).is_some() || world.get::<Riding>(actor).is_some()
}

pub(crate) fn driver_vehicle(world: &World, actor: Entity) -> Option<NetId> {
    let ride = world.get::<Riding>(actor)?;
    let player = world.get::<AuthoritativePlayer>(actor)?;
    (ride.seat == FrontSeat::Driver && player.snapshot.health > 0.0).then_some(ride.vehicle)
}

/// The parked motor is the source of vitals throughout a ride, including after dismounting.
pub(crate) fn edit_vitals(
    world: &mut World,
    actor: Entity,
    hp: bool,
    value: f32,
) -> Result<(f32, f32), SimError> {
    let update = |motor: &mut CharacterMotor| -> Result<_, SimError> {
        let state = motor.state();
        let (health, armour) = if hp {
            (value, state.armour)
        } else {
            (state.health, value)
        };
        motor.set_vitals(health, armour)?;
        Ok((health, armour))
    };
    if let Some(mut seated) = world.get_mut::<Riding>(actor) {
        return update(&mut seated.motor);
    }
    let mut motor = world
        .get_mut::<CharacterMotor>(actor)
        .ok_or(SimError::Invariant("player vitals motor"))?;
    update(&mut motor)
}

/// Only used after an independent standing position has passed clearance checks.
pub(crate) fn remove_for_respawn(world: &mut World, actor: Entity) -> Result<(), SimError> {
    if let Some(ride) = world.get::<Riding>(actor)
        && ride.seat == FrontSeat::Driver
    {
        let id = ride.vehicle;
        let car = world
            .resource::<WorldVehicles>()
            .0
            .get(&id)
            .ok_or(SimError::Invariant("respawn vehicle"))?;
        let (body, running) = (car.entity, car.controls.running());
        vehicle_chassis::set_powertrain_controls(
            world,
            body,
            running,
            VehicleInput {
                handbrake: true,
                ..Default::default()
            },
        )
        .map_err(|error| SimError::Gameplay(error.to_string()))?;
        if let Some(car) = world.resource_mut::<WorldVehicles>().0.get_mut(&id) {
            car.controls.release();
        }
    }
    world.entity_mut(actor).remove::<(Approach, Riding)>();
    Ok(())
}

pub(super) fn occupants(world: &World, vehicle: NetId) -> [Option<PlayerId>; 2] {
    let mut result = [None, None];
    if let Some(actor) = world.resource::<Session>().player
        && let Some(ride) = world.get::<Riding>(actor)
        && ride.vehicle == vehicle
        && let Some(player) = world.get::<AuthoritativePlayer>(actor)
    {
        let index = usize::from(ride.seat == FrontSeat::Passenger);
        result[index] = Some(player.snapshot.identity.player);
    }
    result
}

pub(super) fn panel_seat(world: &World, actor: Entity) -> Option<(NetId, VehiclePanel)> {
    let seated = world.get::<Riding>(actor)?;
    let door = match seated.seat {
        FrontSeat::Driver => VehiclePanel::DoorFrontLeft,
        FrontSeat::Passenger => VehiclePanel::DoorFrontRight,
    };
    Some((seated.vehicle, door))
}

fn pose(world: &World, car: &PlacedVehicle) -> Option<CabinPose> {
    Some(CabinPose {
        entity: car.entity,
        origin: world.get::<Position>(car.entity)?.0,
        rotation: world.get::<Rotation>(car.entity)?.0,
        velocity: world.get::<LinearVelocity>(car.entity)?.0,
        bounds: car.bounds,
    })
}

fn roll_locked(world: &World, actor: Entity) -> bool {
    world
        .get::<CharacterMotor>(actor)
        .is_some_and(CharacterMotor::roll_locked)
}

fn plan(world: &mut World, actor: Entity, car: NetId, seat: FrontSeat) -> Option<SeatApproach> {
    if roll_locked(world, actor) {
        return None;
    }
    let car = world.resource::<WorldVehicles>().0.get(&car)?;
    if car.panels.locked() {
        return None;
    }
    let body = pose(world, car)?;
    let anchors = car.seats.clone()?;
    let player = &world.get::<AuthoritativePlayer>(actor)?.snapshot;
    if !player.grounded || player.health <= 0.0 || player.crouched {
        return None;
    }
    let standing = StandingPlayer {
        entity: actor,
        centre: Vec3::from_array(player.position),
        radius: player.capsule_radius,
        height: player.capsule_height,
        step_height: world.resource::<CharacterDefinition>().step_height,
    };
    world
        .run_system_cached_with(
            front_seat::choose,
            (body, standing, anchors, seat, Access::Enter),
        )
        .ok()
        .flatten()
}

fn enter(world: &mut World, actor: Entity, seat: FrontSeat) -> Result<String, SimError> {
    if !crate::map_travel::idle(world) {
        return Err(SimError::Gameplay(
            "Дождитесь завершения переноса по карте".into(),
        ));
    }
    if roll_locked(world, actor) {
        return Err(SimError::Gameplay("Дождитесь окончания переката".into()));
    }
    let vehicles: Vec<_> = world
        .resource::<WorldVehicles>()
        .0
        .keys()
        .copied()
        .collect();
    let origin = world
        .get::<Position>(actor)
        .ok_or(SimError::Invariant("seat player position"))?
        .0;
    let best = vehicles
        .into_iter()
        .filter_map(|id| plan(world, actor, id, seat).map(|route| (id, route)))
        .min_by(|(_, a), (_, b)| {
            a.doorway
                .distance_squared(origin)
                .total_cmp(&b.doorway.distance_squared(origin))
        });
    let (vehicle, route) =
        best.ok_or_else(|| SimError::Gameplay("Рядом нет свободного входа в машину".into()))?;
    let tick = world.resource::<oren_env::Environment>().tick();
    world.entity_mut(actor).insert(Approach {
        vehicle,
        seat,
        until: tick.saturating_add(APPROACH_LIMIT_TICKS),
        waypoint: route.doorway,
    });
    Ok(if route.door == 0 {
        "Персонаж подходит к левой двери".into()
    } else {
        "Персонаж подходит к правой двери".into()
    })
}

fn mount(world: &mut World, actor: Entity, car: NetId, seat: FrontSeat, route: SeatApproach) {
    let mut entity = world.entity_mut(actor);
    if let Some((motor, capsule)) = entity.take::<(CharacterMotor, Collider)>() {
        entity.insert(Riding {
            vehicle: car,
            seat,
            hip: route.local_hip,
            motor,
            capsule,
        });
        if let Some(mut player) = entity.get_mut::<AuthoritativePlayer>() {
            player.input = PlayerInput {
                view_yaw: player.input.view_yaw,
                view_pitch: player.input.view_pitch,
                ..Default::default()
            };
            player.pressed_inputs = Default::default();
        }
    }
    entity.remove::<Approach>();
}

fn native_intent(world: &World, actor: Entity, base: PlayerInput) -> PlayerInput {
    let Some(approach) = world.get::<Approach>(actor) else {
        return base;
    };
    let Some(position) = world.get::<Position>(actor) else {
        return base;
    };
    let direction = (approach.waypoint - position.0).with_y(0.0);
    PlayerInput {
        movement: [0.0, 1.0],
        walk: true,
        view_yaw: (-direction.x).atan2(-direction.z),
        view_pitch: base.view_pitch,
        ..PlayerInput::default()
    }
}

pub(crate) fn before_physics(world: &mut World) {
    let Some(actor) = world.resource::<Session>().player else {
        return;
    };
    let tick = world.resource::<oren_env::Environment>().tick();
    if let Some(approach) = world.get::<Approach>(actor) {
        let (id, seat, until) = (approach.vehicle, approach.seat, approach.until);
        let user = world
            .get::<AuthoritativePlayer>(actor)
            .map(AuthoritativePlayer::input);
        let cancelled = user.is_some_and(|input| input.jump || input.crouch)
            || world
                .get::<AuthoritativePlayer>(actor)
                .is_some_and(|p| p.snapshot.water.is_some());
        let route = if tick <= until && !cancelled {
            plan(world, actor, id, seat)
        } else {
            None
        };
        match route {
            Some(route)
                if world.get::<Position>(actor).is_some_and(|position| {
                    position.0.distance(route.doorway) <= CLOSE_TO_DOOR
                }) =>
            {
                mount(world, actor, id, seat, route);
            }
            Some(route) => {
                if let Some(mut pending) = world.get_mut::<Approach>(actor) {
                    pending.waypoint = route.doorway;
                }
            }
            None => {
                world.entity_mut(actor).remove::<Approach>();
            }
        }
        if let Some(user) = user {
            let intent = native_intent(world, actor, user);
            if let Some(mut motor) = world.get_mut::<MotorInput>(actor) {
                motor.intent = intent;
            }
        }
    }
    let Some(ride) = world.get::<Riding>(actor) else {
        return;
    };
    if ride.seat != FrontSeat::Driver {
        return;
    }
    let vehicle = ride.vehicle;
    let Some(car) = world
        .resource_mut::<WorldVehicles>()
        .into_inner()
        .0
        .get_mut(&vehicle)
    else {
        return;
    };
    let (body, running, input) = (
        car.entity,
        car.controls.running(),
        car.controls.pedals(tick),
    );
    car.lamps.steer(input.steering);
    if let Err(error) = vehicle_chassis::set_powertrain_controls(world, body, running, input) {
        world.resource_mut::<crate::CoreFault>().0 = Some(SimError::Gameplay(error.to_string()));
    }
}

pub(crate) fn after_physics(world: &mut World) {
    let Some(actor) = world.resource::<Session>().player else {
        return;
    };
    let Some(ride) = world.get::<Riding>(actor) else {
        return;
    };
    let Some(car) = world.resource::<WorldVehicles>().0.get(&ride.vehicle) else {
        return;
    };
    let Some(pose) = pose(world, car) else { return };
    let offset = pose.rotation * ride.hip;
    let seat = pose.origin + offset;
    let angular = world
        .get::<AngularVelocity>(car.entity)
        .map_or(Vec3::ZERO, |velocity| velocity.0);
    let facing = pose.rotation * Vec3::NEG_Z;
    if let Some(mut position) = world.get_mut::<Position>(actor) {
        position.0 = seat;
    }
    if let Some(mut player) = world.get_mut::<AuthoritativePlayer>(actor) {
        player.snapshot.position = seat.to_array();
        player.snapshot.water = None;
        player.snapshot.velocity = (pose.velocity + angular.cross(offset)).to_array();
        player.snapshot.body_yaw = (-facing.x).atan2(-facing.z);
        player.snapshot.grounded = false;
        player.snapshot.ground_support = None;
        player.snapshot.low_ledge = None;
    }
}

pub(crate) fn input(
    world: &mut World,
    actor: Entity,
    vehicle: NetId,
    sequence: u64,
    input: VehicleInput,
) -> Result<(), SimError> {
    if !world
        .get::<Riding>(actor)
        .is_some_and(|ride| ride.vehicle == vehicle && ride.seat == FrontSeat::Driver)
    {
        return Ok(());
    }
    let now = world.resource::<oren_env::Environment>().tick();
    let mut cars = world.resource_mut::<WorldVehicles>();
    let car = cars
        .0
        .get_mut(&vehicle)
        .ok_or(SimError::Invariant("driven vehicle"))?;
    car.controls.accept(sequence, now, input)?;
    Ok(())
}

pub(crate) fn action(
    world: &mut World,
    actor: Entity,
    action: VehicleAction,
) -> Result<String, SimError> {
    if let Some(result) = crate::interactions::action(world, actor, action) {
        return result;
    }
    if let Some(request) = super::panels::Request::from_action(action) {
        return super::panels::toggle(world, actor, request);
    }
    if matches!(
        action,
        VehicleAction::Lights
            | VehicleAction::IndicatorLeft
            | VehicleAction::IndicatorRight
            | VehicleAction::Hazard
            | VehicleAction::Horn
            | VehicleAction::Wipers
            | VehicleAction::Washer
            | VehicleAction::Window
            | VehicleAction::InteriorLight
    ) {
        return lamp_action(world, actor, action);
    }
    if world.get::<Riding>(actor).is_none() {
        if action == VehicleAction::DriverSeat && world.get::<Approach>(actor).is_some() {
            world.entity_mut(actor).remove::<Approach>();
            return Ok("Посадка отменена".into());
        }
        return match action {
            VehicleAction::DriverSeat => enter(world, actor, FrontSeat::Driver),
            VehicleAction::PassengerSeat => enter(world, actor, FrontSeat::Passenger),
            VehicleAction::Key | VehicleAction::Engine => Err(SimError::Gameplay(
                "Для управления зажиганием сядьте за руль".into(),
            )),
            _ => Err(SimError::Invariant("unrouted vehicle panel request")),
        };
    }
    let ride = world
        .get::<Riding>(actor)
        .ok_or(SimError::Invariant("seated actor"))?;
    if action == VehicleAction::DriverSeat {
        return leave(world, actor);
    }
    if ride.seat != FrontSeat::Driver {
        return Err(SimError::Gameplay(
            "Управление двигателем доступно водителю".into(),
        ));
    }
    let vehicle = ride.vehicle;
    let dead = world
        .resource::<WorldVehicles>()
        .0
        .get(&vehicle)
        .is_some_and(|car| crate::vehicle_damage::engine_dead(world, car.entity));
    let mut cars = world.resource_mut::<WorldVehicles>();
    let car = cars
        .0
        .get_mut(&vehicle)
        .ok_or(SimError::Invariant("vehicle ignition"))?;
    if action == VehicleAction::Engine && dead && !car.controls.running() {
        return Err(SimError::Gameplay("Двигатель не заводится".into()));
    }
    match action {
        VehicleAction::Key => car
            .controls
            .key()
            .map(|()| "Положение ключа изменено".to_owned())
            .map_err(|message| SimError::Gameplay(message.into())),
        VehicleAction::Engine => car
            .controls
            .toggle_engine()
            .map(|running| {
                if running {
                    "Двигатель запущен".into()
                } else {
                    "Двигатель заглушен".into()
                }
            })
            .map_err(|message| SimError::Gameplay(message.into())),
        _ => Err(SimError::Gameplay("Вы уже в машине".into())),
    }
}

/// Lamp switches and the horn: for the driver only (the hazard switch is
/// within the passenger's reach too, as in real cars).
fn lamp_action(
    world: &mut World,
    actor: Entity,
    action: VehicleAction,
) -> Result<String, SimError> {
    let Some(ride) = world.get::<Riding>(actor) else {
        return Err(SimError::Gameplay(
            "Для управления светом сядьте в машину".into(),
        ));
    };
    let anyone = matches!(
        action,
        VehicleAction::Hazard | VehicleAction::Window | VehicleAction::InteriorLight
    );
    if ride.seat != FrontSeat::Driver && !anyone {
        return Err(SimError::Gameplay("Свет и сигнал включает водитель".into()));
    }
    let vehicle = ride.vehicle;
    let tick = world.resource::<oren_env::Environment>().tick();
    let mut cars = world.resource_mut::<WorldVehicles>();
    let car = cars
        .0
        .get_mut(&vehicle)
        .ok_or(SimError::Invariant("vehicle lamps"))?;
    Ok(match action {
        VehicleAction::Lights => car.lamps.cycle_beam(),
        VehicleAction::IndicatorLeft => car.lamps.signal(super::lamps::Side::Left),
        VehicleAction::IndicatorRight => car.lamps.signal(super::lamps::Side::Right),
        VehicleAction::Hazard => car.lamps.hazard(),
        VehicleAction::Wipers => car.lamps.cycle_wipers(),
        VehicleAction::Washer => car.lamps.wash(tick),
        VehicleAction::Window => car.lamps.window(),
        VehicleAction::InteriorLight => car.lamps.interior(),
        _ => {
            car.lamps.honk(tick);
            "Сигнал"
        }
    }
    .to_owned())
}

fn leave(world: &mut World, actor: Entity) -> Result<String, SimError> {
    let ride = world
        .get::<Riding>(actor)
        .ok_or(SimError::Invariant("exit seat"))?;
    let (vehicle, seat) = (ride.vehicle, ride.seat);
    let car = world
        .resource::<WorldVehicles>()
        .0
        .get(&vehicle)
        .ok_or(SimError::Invariant("exit vehicle"))?;
    let running = car.controls.running();
    let body = pose(world, car).ok_or(SimError::Invariant("exit vehicle pose"))?;
    let anchors = car
        .seats
        .clone()
        .ok_or(SimError::Invariant("exit front seats"))?;
    let player = &world
        .get::<AuthoritativePlayer>(actor)
        .ok_or(SimError::Invariant("exit player"))?
        .snapshot;
    let yaw = player.body_yaw;
    let standing = StandingPlayer {
        entity: actor,
        centre: Vec3::from_array(player.position),
        radius: player.capsule_radius,
        height: player.capsule_height,
        step_height: world.resource::<CharacterDefinition>().step_height,
    };
    let route = world
        .run_system_cached_with(
            front_seat::choose,
            (body, standing, anchors, seat, Access::Exit),
        )
        .map_err(|_| SimError::Invariant("vehicle exit spatial query"))?
        .ok_or_else(|| {
            SimError::Gameplay("Рядом с машиной нет свободного места для выхода".into())
        })?;
    if seat == FrontSeat::Driver {
        vehicle_chassis::set_powertrain_controls(
            world,
            body.entity,
            running,
            VehicleInput::default(),
        )
        .map_err(|error| SimError::Gameplay(error.to_string()))?;
        if let Some(car) = world.resource_mut::<WorldVehicles>().0.get_mut(&vehicle) {
            car.controls.release();
        }
    }
    let mut entity = world.entity_mut(actor);
    let mut ride = entity
        .take::<Riding>()
        .ok_or(SimError::Invariant("restore riding capsule"))?;
    ride.motor.resume_from_vehicle(yaw);
    if let Some(mut player) = entity.get_mut::<AuthoritativePlayer>() {
        player.input = PlayerInput {
            view_yaw: yaw,
            view_pitch: player.input.view_pitch,
            ..Default::default()
        };
        player.pressed_inputs = Default::default();
    }
    entity.insert((
        ride.motor,
        ride.capsule,
        Position(route.doorway),
        MotorInput {
            intent: PlayerInput {
                view_yaw: yaw,
                ..Default::default()
            },
            jump_pressed: false,
        },
    ));
    Ok("Персонаж вышел из машины".into())
}

/// Vehicle the character sits in, if any.
pub(crate) fn seated_vehicle(world: &World, actor: Entity) -> Option<NetId> {
    world.get::<Riding>(actor).map(|ride| ride.vehicle)
}
