//! Authoritative catalogue vehicles placed on clear, supported ground.

pub(crate) mod cargo_bed;
mod controls;
pub(crate) mod drive_modes;
mod front_seat;
mod lamps;
mod panels;
pub(super) mod ride_surface;
pub(crate) mod riding;
pub(crate) mod service;

use super::{
    AuthoritativePlayer, Definitions, Session, SimError, arena::ArenaBody,
    map_collision::MapTerrain, vehicle_chassis,
};
use avian3d::{
    collision::collider::contact_query::intersection_test,
    prelude::{
        Collider, LinearVelocity, Position, RigidBody, Rotation, Sensor, SpatialQuery,
        SpatialQueryFilter,
    },
};
use bevy_ecs::prelude::*;
use bevy_math::{Dir3, Mat3, Quat, Vec3};
use oren_mapgen::material::MapMaterial;
use oren_shared::{
    MAX_VEHICLE_ENGINE_SAMPLES, MAX_WORLD_VEHICLES, NetId, PlayerId, PlayerSnapshot, SurfaceKey,
    SurfacePose, SurfaceShape, SurfaceSnapshot, VehicleCustomization, VehicleEngineSample,
    VehicleIgnition, VehicleInput, VehicleInstruments, VehiclePanels, VehicleSnapshot,
};
use oren_vehicles::{PartId, StockChassis, VehicleId};
use std::collections::BTreeMap;

#[derive(Default, Resource)]
pub(super) struct WorldVehicles(BTreeMap<NetId, PlacedVehicle>);

pub(super) fn vehicle_bodies(world: &World) -> impl Iterator<Item = Entity> + '_ {
    world
        .get_resource::<WorldVehicles>()
        .into_iter()
        .flat_map(|vehicles| vehicles.0.values().map(|car| car.entity))
}

/// Network identity of a placed vehicle body.
pub(crate) fn vehicle_id_of(world: &World, entity: Entity) -> Option<NetId> {
    world
        .get_resource::<WorldVehicles>()?
        .0
        .iter()
        .find(|(_, car)| car.entity == entity)
        .map(|(id, _)| *id)
}

/// A dead engine stops: the ignition falls back to "key inserted".
pub(crate) fn stall_engine(world: &mut World, entity: Entity) {
    if let Some(mut cars) = world.get_resource_mut::<WorldVehicles>()
        && let Some(car) = cars.0.values_mut().find(|car| car.entity == entity)
    {
        car.controls.stall();
    }
}

/// Body to repair for the local player: the one they sit in, else the
/// nearest within 8 m.
pub(crate) fn vehicle_for_repair(world: &World) -> Option<Entity> {
    let cars = world.get_resource::<WorldVehicles>()?;
    let player = world.resource::<crate::Session>().player?;
    if let Some(id) = riding::seated_vehicle(world, player) {
        return cars.0.get(&id).map(|car| car.entity);
    }
    let at = world.get::<Position>(player)?.0;
    cars.0
        .values()
        .filter_map(|car| {
            world
                .get::<Position>(car.entity)
                .map(|position| (car.entity, position.0.distance(at)))
        })
        .filter(|(_, distance)| *distance < 8.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(entity, _)| entity)
}

/// The collider entity belongs to a placed vehicle body.
pub(crate) fn is_vehicle_body(world: &World, entity: Entity) -> bool {
    world
        .get_resource::<WorldVehicles>()
        .is_some_and(|cars| cars.0.values().any(|car| car.entity == entity))
}

struct PlacedVehicle {
    entity: Entity,
    owner: PlayerId,
    model: VehicleId,
    model_sha256: String,
    paint: Option<[u8; 3]>,
    parts: Vec<String>,
    bounds: [Vec3; 2],
    seats: Option<oren_vehicles::FrontSeats>,
    panels: VehiclePanels,
    controls: controls::DriveControls,
    lamps: lamps::Lamps,
    plate: String,
    grime: service::Grime,
}

#[derive(Component)]
pub(super) struct VehicleSupport {
    id: NetId,
    revision: u64,
    pub(super) centre: Vec3,
    pub(super) shape: SurfaceShape,
}

impl VehicleSupport {
    pub(super) fn key(&self) -> SurfaceKey {
        SurfaceKey {
            id: self.id,
            revision: self.revision,
        }
    }

    pub(super) fn pose(&self, position: &Position, rotation: &Rotation) -> SurfacePose {
        SurfacePose {
            position: (position.0 + rotation.0 * self.centre).to_array(),
            rotation: rotation.0.to_array(),
        }
    }
}

pub(super) fn stock_definition(world: &World, id: &VehicleId) -> Result<StockChassis, SimError> {
    let stock = world
        .resource::<Definitions>()
        .stock_chassis
        .as_ref()
        .and_then(|catalogue| {
            catalogue
                .vehicle(id)
                .or_else(|| catalogue.vehicle(&id.replacement_for_legacy_id()?))
        })
        .cloned()
        .ok_or_else(|| SimError::Gameplay(format!("Не найдено штатное шасси {id}")))?;
    if !stock.auxiliary_wheels.is_empty() && stock.tandem_axle().is_none() {
        return Err(SimError::Gameplay(format!(
            "У {id} другая схема дополнительных колёс"
        )));
    }
    Ok(stock)
}

pub(super) fn spawn_stock(
    world: &mut World,
    stock: &StockChassis,
    position: Vec3,
    rotation: Quat,
) -> Result<(Entity, SurfaceShape), SimError> {
    let catalog = world.resource::<Definitions>().cargo_beds.as_ref();
    let shape = cargo_bed::shape_for_stock(stock, catalog)?;
    let bounds = stock.body_bounds.map(Vec3::from_array);
    let body = vehicle_chassis::spawn_stock_chassis(
        world,
        &stock.handling,
        stock.wheel_centres.map(Vec3::from_array),
        bounds,
        position,
        rotation,
        [stock.tandem_axle(), stock.front_middle_geometry],
    )
    .map_err(|error| SimError::Gameplay(error.to_string()))?;
    if matches!(shape, SurfaceShape::Bed(_)) {
        let [low, high] = bounds;
        world
            .entity_mut(body)
            .insert(cargo_bed::collider(shape, (low + high) * 0.5));
    }
    Ok((body, shape))
}

fn paint(value: &str) -> Result<[u8; 3], SimError> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() == 6
        && digits.bytes().all(|digit| digit.is_ascii_hexdigit())
        && let Ok(number) = u32::from_str_radix(digits, 16)
    {
        let [_, red, green, blue] = number.to_be_bytes();
        return Ok([red, green, blue]);
    }
    Err(SimError::Gameplay(
        "Цвет задаётся шестью цифрами RGB, например #1E90FF".into(),
    ))
}

fn spawn_model(world: &World, name: &str) -> Result<VehicleId, SimError> {
    let exact = VehicleId::new(name);
    if let Ok(id) = &exact
        && world
            .resource::<Definitions>()
            .stock_chassis
            .as_ref()
            .is_some_and(|cars| cars.vehicle(id).is_some())
    {
        return Ok(id.clone());
    }
    let stock = match name.to_lowercase().as_str() {
        "sedan" | "седан" => "accord",
        "hatchback" | "хэтчбек" | "хетчбек" => "golfv",
        "suv" | "внедорожник" => "g6319amg",
        "sport" | "sportscar" | "спорткар" => "bmw8i",
        "van" | "minibus" | "микроавтобус" => "buhanka",
        "pickup" | "пикап" => "toyotatundra",
        _ => return exact.map_err(|error| SimError::Gameplay(error.to_string())),
    };
    VehicleId::new(stock).map_err(|error| SimError::Gameplay(error.to_string()))
}

pub(super) fn create(
    world: &mut World,
    model: &str,
    colour: Option<&str>,
) -> Result<String, SimError> {
    let id = spawn_model(world, model)?;
    let stock = stock_definition(world, &id)?;
    let id = stock.id.clone();
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("spawn vehicle session"))?;
    let player = world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("spawn vehicle player"))?;
    let actor = &player.snapshot;
    if !stock.player_accessible && actor.identity.permission < oren_shared::Permission::Dev {
        return Err(SimError::Gameplay(format!("Модель {id} недоступна")));
    }
    if !actor.grounded || actor.water.is_some() {
        return Err(SimError::Gameplay("Вызвать машину можно с земли".into()));
    }
    let paint = colour.map(paint).transpose()?;
    let owner = actor.identity.player;
    let evict = eviction_candidate(world, actor, player.input.view_yaw)?;
    let rotation = Quat::from_rotation_y(actor.body_yaw);
    let search = SpawnSearch {
        recovery: None,
        point: Vec3::from_array(actor.position) - Vec3::Y * (actor.capsule_height * 0.5),
        rotation,
        wheel_centres: stock.wheel_centres.map(Vec3::from_array),
        middle: [stock.tandem_axle(), stock.front_middle_geometry],
        bounds: stock.body_bounds.map(Vec3::from_array),
        handling: stock.handling.clone(),
    };
    let (position, rotation) = world
        .run_system_cached_with(find_space, search)
        .map_err(|_| SimError::Invariant("spawn vehicle spatial query"))?
        .ok_or_else(|| SimError::Gameplay("Впереди нет свободного места для машины".into()))?;

    if let Some(expired) = evict {
        remove(world, expired)?;
    }
    let net_id = place(world, &stock, owner, paint, position, rotation)?;
    Ok(format!("Машина {id} создана (№ {})", net_id.get()))
}

/// Put a stock car into the world at a free pose found by the caller.
pub(super) fn place(
    world: &mut World,
    stock: &StockChassis,
    owner: PlayerId,
    paint: Option<[u8; 3]>,
    position: Vec3,
    rotation: Quat,
) -> Result<NetId, SimError> {
    let id = stock.id.clone();
    let mut ids = world.resource::<Session>().ids.clone();
    let net_id = ids.allocate()?;
    let (entity, shape) = spawn_stock(world, stock, position, rotation)?;
    // A created car waits on its parking brake until the first driver takes control.
    let waiting_for_driver = VehicleInput {
        handbrake: true,
        ..VehicleInput::default()
    };
    if let Err(error) =
        vehicle_chassis::set_powertrain_controls(world, entity, false, waiting_for_driver)
    {
        world.despawn(entity);
        return Err(SimError::Gameplay(error.to_string()));
    }
    let [low, high] = stock.body_bounds.map(Vec3::from_array);
    let seats = world
        .resource::<Definitions>()
        .front_seats
        .as_ref()
        .and_then(|cabins| cabins.front_seats(&id))
        .cloned();
    world.entity_mut(entity).insert(VehicleSupport {
        id: net_id,
        revision: 1,
        centre: (low + high) * 0.5,
        shape,
    });
    if matches!(shape, SurfaceShape::Bed(_)) {
        world
            .entity_mut(entity)
            .insert(ride_surface::BedMotion::default());
    }
    world.resource_mut::<Session>().ids = ids;
    let plate = service::fresh_plate(world, net_id);
    world.resource_mut::<WorldVehicles>().0.insert(
        net_id,
        PlacedVehicle {
            entity,
            owner,
            model: id.clone(),
            model_sha256: stock.model_sha256.clone(),
            paint,
            parts: Vec::new(),
            bounds: [low, high],
            seats,
            panels: VehiclePanels::default(),
            controls: controls::DriveControls::default(),
            lamps: lamps::Lamps::default(),
            plate,
            grime: service::Grime::default(),
        },
    );
    Ok(net_id)
}

/// Every car for the world save.
pub(crate) fn saved_vehicles(
    world: &World,
) -> Result<Vec<crate::world_save::SavedVehicle>, SimError> {
    let tick = world.resource::<oren_env::Environment>().tick();
    world
        .resource::<WorldVehicles>()
        .0
        .iter()
        .map(|(&id, car)| {
            let body = world
                .get_entity(car.entity)
                .map_err(|_| SimError::Invariant("saved vehicle entity"))?;
            let position = body
                .get::<Position>()
                .ok_or(SimError::Invariant("saved vehicle position"))?;
            let rotation = body
                .get::<Rotation>()
                .ok_or(SimError::Invariant("saved vehicle rotation"))?;
            Ok(crate::world_save::SavedVehicle {
                model: car.model.as_str().to_owned(),
                paint: car.paint,
                parts: car.parts.clone(),
                position: position.0.to_array(),
                rotation: rotation.0.normalize().to_array(),
                panels: car.panels,
                lights: car.lamps.snapshot(None, tick),
                cabin: car.lamps.cabin(tick),
                damage: body
                    .get::<crate::vehicle_damage::VehicleDamage>()
                    .map(|damage| damage.state(id)),
                plate: car.plate.clone(),
                grime: car.grime.bytes(),
            })
        })
        .collect()
}

/// A standing point beside the left of the car the actor sits in, for saves
/// made while driving (the player is restored on foot).
pub(crate) fn beside_seated_car(world: &World, actor: Entity) -> Option<[f32; 3]> {
    let vehicle = riding::seated_vehicle(world, actor)?;
    let car = world.resource::<WorldVehicles>().0.get(&vehicle)?;
    let position = world.get::<Position>(car.entity)?.0;
    let rotation = world.get::<Rotation>(car.entity)?.0;
    let [low, _] = car.bounds;
    let local = Vec3::new(low.x - 0.8, low.y + 0.95, 0.0);
    Some((position + rotation * local).to_array())
}

/// Every saved model exists in the catalogue.
pub(crate) fn check_models(
    world: &World,
    saved: &[crate::world_save::SavedVehicle],
) -> Result<(), SimError> {
    for car in saved {
        let id = VehicleId::new(&car.model)
            .map_err(|error| SimError::Gameplay(format!("Сохранение: {error}")))?;
        stock_definition(world, &id)?;
    }
    Ok(())
}

/// Replace every car with the saved ones. Nobody may sit in a car.
pub(crate) fn replace_all(
    world: &mut World,
    saved: &[crate::world_save::SavedVehicle],
) -> Result<(), SimError> {
    let owner = world
        .resource::<Session>()
        .player
        .and_then(|entity| world.get::<AuthoritativePlayer>(entity))
        .map(|player| player.snapshot.identity.player)
        .ok_or(SimError::Invariant("load vehicles player"))?;
    // Validate every model first: a bad save changes nothing.
    let mut stocks = Vec::with_capacity(saved.len());
    for car in saved {
        let id = VehicleId::new(&car.model)
            .map_err(|error| SimError::Gameplay(format!("Сохранение: {error}")))?;
        stocks.push(stock_definition(world, &id)?);
    }
    let existing: Vec<NetId> = world
        .resource::<WorldVehicles>()
        .0
        .keys()
        .copied()
        .collect();
    for id in existing {
        remove(world, id)?;
    }
    for (car, stock) in saved.iter().zip(&stocks) {
        let rotation = Quat::from_array(car.rotation).normalize();
        let id = place(
            world,
            stock,
            owner,
            car.paint,
            Vec3::from_array(car.position),
            rotation,
        )?;
        let entity = {
            let mut cars = world.resource_mut::<WorldVehicles>();
            let placed = cars
                .0
                .get_mut(&id)
                .ok_or(SimError::Invariant("loaded vehicle"))?;
            placed.panels = car.panels;
            placed.parts = car.parts.clone();
            placed.lamps = lamps::Lamps::restore(car.lights);
            placed.lamps.restore_cabin(car.cabin);
            if !car.plate.is_empty() {
                placed.plate = car.plate.clone();
            }
            placed.grime = service::Grime::from_bytes(car.grime);
            placed.entity
        };
        if let Some(damage) = &car.damage
            && let Some(mut state) = world.get_mut::<crate::vehicle_damage::VehicleDamage>(entity)
        {
            state.restore(damage);
        }
    }
    Ok(())
}

pub(super) fn configure(
    world: &mut World,
    actor: Entity,
    choice: VehicleCustomization,
) -> Result<String, SimError> {
    let player = &world
        .get::<AuthoritativePlayer>(actor)
        .ok_or(SimError::Invariant("vehicle customization player"))?
        .snapshot;
    let car = world
        .resource::<WorldVehicles>()
        .0
        .get(&choice.vehicle)
        .filter(|car| car.owner == player.identity.player)
        .ok_or_else(|| SimError::Gameplay("Тюнинг доступен для вашей машины".into()))?;
    if car.model_sha256 != choice.stock_sha256 {
        return Err(SimError::Gameplay("Выбран другой кузов машины".into()));
    }
    let position = world
        .get::<Position>(car.entity)
        .ok_or(SimError::Invariant("vehicle customization position"))?;
    let velocity = world
        .get::<LinearVelocity>(car.entity)
        .ok_or(SimError::Invariant("vehicle customization velocity"))?;
    if !player.grounded
        || player.health <= 0.0
        || position
            .0
            .distance_squared(Vec3::from_array(player.position))
            > oren_shared::VEHICLE_TUNING_DISTANCE.powi(2)
        || velocity.0.length_squared() > oren_shared::VEHICLE_TUNING_SPEED.powi(2)
        || riding::occupants(world, choice.vehicle)
            .into_iter()
            .any(|seat| seat.is_some())
    {
        return Err(SimError::Gameplay(
            "Встаньте рядом со своей припаркованной машиной и освободите сиденья".into(),
        ));
    }
    let parts = if choice.parts.is_empty() {
        Vec::new()
    } else {
        let tuning = world
            .resource::<Definitions>()
            .stock_tuning
            .as_ref()
            .ok_or_else(|| SimError::Gameplay("Каталог деталей недоступен".into()))?;
        let parts = choice
            .parts
            .into_iter()
            .map(PartId::new)
            .collect::<Result<_, _>>()
            .map_err(|error| SimError::Gameplay(error.to_string()))?;
        tuning
            .selection(&car.model, &car.model_sha256, parts)
            .map_err(|error| SimError::Gameplay(error.to_string()))?
            .definition()
            .installed
            .into_iter()
            .map(|part| part.part.as_str().to_owned())
            .collect()
    };
    let mut cars = world.resource_mut::<WorldVehicles>();
    let car = cars
        .0
        .get_mut(&choice.vehicle)
        .ok_or(SimError::Invariant("vehicle customization target"))?;
    car.parts = parts;
    car.paint = choice.paint;
    Ok(format!("Машина № {} обновлена", choice.vehicle.get()))
}

fn eviction_candidate(
    world: &World,
    actor: &PlayerSnapshot,
    view_yaw: f32,
) -> Result<Option<NetId>, SimError> {
    let vehicles = &world.resource::<WorldVehicles>().0;
    if vehicles.len() < MAX_WORLD_VEHICLES {
        return Ok(None);
    }
    let forward = Quat::from_rotation_y(view_yaw) * Vec3::NEG_Z;
    for (id, car) in vehicles {
        if crate::interactions::has_cargo(world, *id) {
            continue;
        }
        if riding::occupants(world, *id)
            .into_iter()
            .any(|seat| seat.is_some())
        {
            continue;
        }
        let position = world
            .get::<Position>(car.entity)
            .ok_or(SimError::Invariant("parked vehicle position"))?;
        let offset = (position.0 - Vec3::from_array(actor.position)).with_y(0.0);
        // Require a generous margin behind the view to account for the third-person camera.
        if offset.length_squared() > 150.0_f32.powi(2) && forward.dot(offset.normalize()) < -0.5 {
            return Ok(Some(*id));
        }
    }
    Err(SimError::Gameplay(
        "Предел 50 машин. Уберите одну из созданных машин.".into(),
    ))
}

pub(super) fn delete(world: &mut World, chosen: Option<NetId>) -> Result<String, SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("delete vehicle session"))?;
    let owner = world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("delete vehicle owner"))?
        .snapshot
        .identity
        .player;
    let vehicles = &world.resource::<WorldVehicles>().0;
    let id = match chosen {
        Some(id) => vehicles
            .get(&id)
            .filter(|car| car.owner == owner)
            .map(|_| id),
        None => vehicles
            .iter()
            .rev()
            .find(|(_, car)| car.owner == owner)
            .map(|(id, _)| *id),
    }
    .ok_or_else(|| SimError::Gameplay("Нет подходящей созданной вами машины".into()))?;
    if crate::interactions::has_cargo(world, id) {
        return Err(SimError::Gameplay("Сначала разгрузите кузов".into()));
    }
    remove(world, id)?;
    Ok(format!("Машина № {} убрана", id.get()))
}

fn remove(world: &mut World, id: NetId) -> Result<(), SimError> {
    if riding::occupants(world, id)
        .into_iter()
        .any(|seat| seat.is_some())
    {
        return Err(SimError::Gameplay(
            "Сначала освободите сиденья машины".into(),
        ));
    }
    let car = world
        .resource_mut::<WorldVehicles>()
        .0
        .remove(&id)
        .ok_or(SimError::Invariant("remove vehicle identity"))?;
    if !world.despawn(car.entity) {
        return Err(SimError::Invariant("remove vehicle body"));
    }
    Ok(())
}

pub(super) fn snapshots(
    world: &World,
    surfaces: &mut Vec<SurfaceSnapshot>,
) -> Result<Vec<VehicleSnapshot>, SimError> {
    let tick = world.resource::<oren_env::Environment>().tick();
    world
        .resource::<WorldVehicles>()
        .0
        .iter()
        .map(|(&id, car)| {
            let body = world
                .get_entity(car.entity)
                .map_err(|_| SimError::Invariant("vehicle entity"))?;
            let position = body
                .get::<Position>()
                .ok_or(SimError::Invariant("vehicle position"))?;
            let rotation = body
                .get::<Rotation>()
                .ok_or(SimError::Invariant("vehicle rotation"))?;
            let velocity = body
                .get::<LinearVelocity>()
                .ok_or(SimError::Invariant("vehicle velocity"))?
                .0
                .to_array();
            let support = body
                .get::<VehicleSupport>()
                .ok_or(SimError::Invariant("vehicle support shape"))?;
            surfaces.push(SurfaceSnapshot {
                key: support.key(),
                data_name: format!("vehicle_{}", id.get()),
                shape: support.shape,
                pose: support.pose(position, rotation),
            });
            let wheels = vehicle_chassis::wheel_poses(&body)
                .ok_or(SimError::Invariant("vehicle wheel articulation"))?;
            Ok(VehicleSnapshot {
                id,
                owner: car.owner,
                model: car.model.as_str().to_owned(),
                model_sha256: car.model_sha256.clone(),
                pose: SurfacePose {
                    position: position.0.to_array(),
                    rotation: rotation.0.to_array(),
                },
                velocity,
                paint: car.paint,
                occupants: riding::occupants(world, id),
                wheels: wheels.primary,
                middle_wheels: wheels.middle,
                front_middle_wheels: wheels.front_middle,
                panels: car.panels,
                lights: {
                    let occupants = riding::occupants(world, id);
                    let driver = occupants[0].map(|_| {
                        let gear = body
                            .get::<vehicle_chassis::Powertrain>()
                            .map_or(1, vehicle_chassis::Powertrain::gear);
                        (car.controls.pedals(tick), gear)
                    });
                    car.lamps.snapshot(driver, tick)
                },
                cabin: car.lamps.cabin(tick),
                parts: car.parts.clone(),
                plate: car.plate.clone(),
                grime: car.grime.bytes(),
            })
        })
        .collect()
}

pub(super) fn engine_samples(
    world: &World,
    vehicles: &[VehicleSnapshot],
    listener: Option<&PlayerSnapshot>,
) -> Vec<VehicleEngineSample> {
    let Some(listener) = listener else {
        return Vec::new();
    };
    let listener = Vec3::from_array(listener.position);
    let cars = world.resource::<WorldVehicles>();
    let candidates = vehicles
        .iter()
        .enumerate()
        .filter_map(|(index, snapshot)| {
            let car = cars.0.get(&snapshot.id)?;
            if !car.controls.running() {
                return None;
            }
            let (rpm, load) = world
                .get::<vehicle_chassis::Powertrain>(car.entity)?
                .engine_sample()?;
            let vehicle_index = u8::try_from(index).ok()?;
            let distance = Vec3::from_array(snapshot.pose.position).distance_squared(listener);
            Some((
                distance,
                VehicleEngineSample {
                    vehicle_index,
                    rpm,
                    load,
                },
            ))
        })
        .collect();
    nearest_engines(candidates)
}

pub(super) fn vehicle_instruments(
    world: &World,
    vehicles: &[VehicleSnapshot],
    listener: Option<&PlayerSnapshot>,
) -> Option<VehicleInstruments> {
    let player = listener?.identity.player;
    let (index, snapshot) = vehicles
        .iter()
        .enumerate()
        .find(|(_, snapshot)| snapshot.occupants.contains(&Some(player)))?;
    let vehicle = world.resource::<WorldVehicles>().0.get(&snapshot.id)?;
    let powertrain = world.get::<vehicle_chassis::Powertrain>(vehicle.entity)?;
    let ignition = vehicle.controls.ignition();
    let rpm = match ignition {
        VehicleIgnition::Running => powertrain.engine_sample()?.0,
        VehicleIgnition::KeyOut | VehicleIgnition::KeyInserted => 0,
    };
    Some(VehicleInstruments {
        vehicle_index: u8::try_from(index).ok()?,
        gear: powertrain.gear(),
        ignition,
        rpm,
    })
}

fn nearest_engines(mut candidates: Vec<(f32, VehicleEngineSample)>) -> Vec<VehicleEngineSample> {
    // Snapshot vehicles are already sorted by NetId, so their indices are
    // the deterministic tie breaker for equally distant running engines.
    candidates.sort_unstable_by(|(a, first), (b, second)| {
        a.total_cmp(b)
            .then_with(|| first.vehicle_index.cmp(&second.vehicle_index))
    });
    candidates.truncate(MAX_VEHICLE_ENGINE_SAMPLES);
    let mut selected: Vec<_> = candidates.into_iter().map(|(_, engine)| engine).collect();
    selected.sort_unstable_by_key(|engine| engine.vehicle_index);
    selected
}

/// Recover a driver's existing car. The ordinary placement tests must pass for
/// every wheel and the body before any part of the old pose is changed.
pub(crate) fn recover_vehicle(world: &mut World, id: NetId) -> Result<bool, SimError> {
    let car = world
        .resource::<WorldVehicles>()
        .0
        .get(&id)
        .ok_or(SimError::Invariant("recovery vehicle"))?;
    let stock = stock_definition(world, &car.model)?;
    let entity = car.entity;
    let origin = world
        .get::<Position>(entity)
        .ok_or(SimError::Invariant("recovery vehicle position"))?
        .0;
    let forward = world
        .get::<Rotation>(entity)
        .ok_or(SimError::Invariant("recovery vehicle rotation"))?
        .0
        * Vec3::NEG_Z;
    let heading = Quat::from_rotation_y((-forward.x).atan2(-forward.z));
    let spawn = Vec3::from_array(world.resource::<Definitions>().initial.spawn_position);
    let roots = crate::map_collision::runtime::recovery::vehicle_points(world, origin, spawn);
    let mut found = None;
    for rotation in [
        heading,
        heading * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
    ] {
        let search = SpawnSearch {
            recovery: Some((entity, roots.clone())),
            point: origin,
            rotation,
            wheel_centres: stock.wheel_centres.map(Vec3::from_array),
            middle: [stock.tandem_axle(), stock.front_middle_geometry],
            bounds: stock.body_bounds.map(Vec3::from_array),
            handling: stock.handling.clone(),
        };
        found = world
            .run_system_cached_with(find_space, search)
            .map_err(|_| SimError::Invariant("recover vehicle spatial query"))?;
        if found.is_some() {
            break;
        }
    }
    let Some((position, rotation)) = found else {
        return Ok(false);
    };
    world.entity_mut(entity).insert((
        Position(position),
        Rotation(rotation),
        LinearVelocity(Vec3::ZERO),
        avian3d::prelude::AngularVelocity(Vec3::ZERO),
    ));
    if let Some(car) = world.resource_mut::<WorldVehicles>().0.get_mut(&id) {
        car.controls.release();
    }
    Ok(true)
}

struct SpawnSearch {
    recovery: Option<(Entity, Vec<Vec3>)>,
    point: Vec3,
    rotation: Quat,
    wheel_centres: [Vec3; 4],
    middle: [Option<oren_vehicles::AuxiliaryGeometry>; 2],
    bounds: [Vec3; 2],
    handling: oren_vehicles::Handling,
}

const SPAWN_PROBE_UP: f32 = 0.70;
const SPAWN_PROBE_LENGTH: f32 = 1.4;
const SPAWN_MIN_NORMAL_Y: f32 = 0.965;
const SPAWN_MAX_RELIEF: f32 = 0.16;
const SPAWN_CLEARANCE: f32 = 0.055;

struct SpawnGround {
    point: Vec3,
    normal: Vec3,
    distance: f32,
    material: Option<MapMaterial>,
}

fn find_space(
    In(search): In<SpawnSearch>,
    spatial: SpatialQuery,
    solids: Query<(Has<Sensor>, Has<ArenaBody>, Option<&RigidBody>)>,
    map_terrain: Query<&MapTerrain>,
    colliders: Query<(Entity, &Collider, &Position, &Rotation), Without<Sensor>>,
) -> Option<(Vec3, Quat)> {
    let SpawnSearch {
        recovery,
        point,
        rotation,
        wheel_centres,
        middle,
        bounds: [low, high],
        handling,
    } = search;
    let forward = rotation * Vec3::NEG_Z;
    let lateral = rotation * Vec3::X;
    let width = (high.x - low.x + 0.55).max(2.0);
    let distance = high.z.max(0.0) + 2.3;
    let excluded = recovery.as_ref().map(|(entity, _)| *entity);
    let filter = SpatialQueryFilter::default().with_excluded_entities(excluded);
    let clearance = Vec3::new(0.22, 0.0, 0.22);
    let base = low.with_y(0.02).min(low) - clearance;
    let top = high + clearance;
    let centre = (base + top) * 0.5;
    let size = top - base;
    let envelope = Collider::cuboid(size.x, size.y, size.z);
    let is_solid = |entity| solids.get(entity).is_ok_and(|(sensor, _, _)| !sensor);
    let ground_hit = |origin: Vec3, direction: Dir3, max_distance: f32| {
        let hit = spatial.cast_ray_predicate(
            origin,
            direction,
            max_distance,
            true,
            &filter,
            &is_solid,
        )?;
        let (_, arena, body) = solids.get(hit.entity).ok()?;
        if body != Some(&RigidBody::Static)
            || hit.normal.y < SPAWN_MIN_NORMAL_Y
            || hit.distance <= 0.01
        {
            return None;
        }
        let point = origin + *direction * hit.distance;
        let material = if point.y > 0.0 {
            map_terrain
                .get(hit.entity)
                .ok()
                .zip(colliders.get(hit.entity).ok())
                .and_then(|(terrain, (_, collider, position, orientation))| {
                    terrain.wheel_material(
                        collider,
                        position,
                        orientation,
                        origin,
                        *direction,
                        hit.distance,
                    )
                })
        } else {
            None
        };
        let valid = if excluded.is_some() {
            arena || material == Some(MapMaterial::Road)
        } else {
            arena || material.is_some()
        };
        valid.then_some(SpawnGround {
            point,
            normal: hit.normal,
            distance: hit.distance,
            material,
        })
    };
    let envelope_clear = |root: Vec3, orientation: Quat| {
        let centre = root + orientation * centre;
        // Include colliders created by preceding commands in the same fixed step.
        !colliders.iter().any(|(entity, body, position, rotation)| {
            Some(entity) != excluded
                && intersection_test(&envelope, centre, orientation, body, position.0, rotation.0)
                    .unwrap_or(true)
        })
    };
    let ordinary_roots = [
        (0.0, 0.0),
        (0.0, -width),
        (0.0, width),
        (1.8, 0.0),
        (1.8, -width),
        (1.8, width),
    ]
    .map(|(forward_offset, side_offset)| {
        point + forward * (distance + forward_offset) + lateral * side_offset
    });
    let roots = recovery
        .as_ref()
        .map_or(ordinary_roots.as_slice(), |(_, roots)| roots.as_slice());
    let middle_centres =
        middle.map(|axle| axle.map(|axle| axle.wheel_centres.map(Vec3::from_array)));
    for mut root in roots.iter().copied() {
        let ground = wheel_centres
            .into_iter()
            .chain(middle_centres.into_iter().flatten().flatten())
            .try_fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(lowest, highest), wheel| {
                    let origin = root + rotation * wheel.with_y(0.0) + Vec3::Y * SPAWN_PROBE_UP;
                    let height = ground_hit(origin, Dir3::NEG_Y, SPAWN_PROBE_LENGTH)?.point.y;
                    Some((lowest.min(height), highest.max(height)))
                },
            );
        let Some((lowest, highest)) = ground else {
            continue;
        };
        if highest - lowest > SPAWN_MAX_RELIEF {
            continue;
        }
        root.y = highest + SPAWN_CLEARANCE;
        if envelope_clear(root, rotation) {
            return Some((root, rotation));
        }
    }

    // Keep every existing flat placement ahead of the extra paved-slope attempt.
    let chassis =
        vehicle_chassis::stock_config(&handling, wheel_centres, [low, high], middle).ok()?;
    roots.iter().copied().find_map(|root| {
        let (root, orientation) = sloped_road_pose(root, forward, &chassis, &ground_hit)?;
        envelope_clear(root, orientation).then_some((root, orientation))
    })
}

fn sloped_road_pose(
    mut root: Vec3,
    forward: Vec3,
    chassis: &vehicle_chassis::ChassisConfig,
    ground_hit: &impl Fn(Vec3, Dir3, f32) -> Option<SpawnGround>,
) -> Option<(Vec3, Quat)> {
    let centre = ground_hit(
        root + Vec3::Y * SPAWN_PROBE_UP,
        Dir3::NEG_Y,
        SPAWN_PROBE_LENGTH,
    )?;
    let up = centre.normal.try_normalize()?;
    if centre.material != Some(MapMaterial::Road) || up.with_y(0.0) == Vec3::ZERO {
        return None;
    }

    // Keep the intended horizontal heading. Lift the forward axis into the
    // road plane rather than letting an angled crossfall turn the vehicle.
    let forward = forward
        .with_y(-up.dot(forward.with_y(0.0)) / up.y)
        .try_normalize()?;
    let orientation = Quat::from_mat3(&Mat3::from_cols(forward.cross(up), up, -forward));
    root.y = centre.point.y + SPAWN_CLEARANCE / up.y;
    let suspension_down = Dir3::new(-(orientation * Vec3::Y)).ok()?;
    let mut lowest = 0.0_f32;
    let mut highest = 0.0_f32;
    for (mount, radius) in chassis.wheel_geometry() {
        let origin = root + orientation * Vec3::from_array(mount);
        let wheel = ground_hit(
            origin,
            suspension_down,
            chassis.spring.maximum_length_m as f32 + radius,
        )?;
        // The published pose must have reachable, non-bottomed springs that
        // already carry load when placed at rest.
        let travel = f64::from(wheel.distance - radius);
        if !(chassis.spring.minimum_length_m..chassis.spring.rest_length_m).contains(&travel) {
            return None;
        }
        let midpoint = ground_hit(
            centre.point.lerp(wheel.point, 0.5) + Vec3::Y * SPAWN_PROBE_UP,
            Dir3::NEG_Y,
            SPAWN_PROBE_LENGTH,
        )?;
        for contact in [wheel, midpoint] {
            if contact.material != Some(MapMaterial::Road)
                || contact.normal.dot(up) < SPAWN_MIN_NORMAL_Y
            {
                return None;
            }
            let relief = up.dot(contact.point - centre.point);
            lowest = lowest.min(relief);
            highest = highest.max(relief);
        }
    }
    (highest - lowest <= SPAWN_MAX_RELIEF).then_some((root, orientation))
}
