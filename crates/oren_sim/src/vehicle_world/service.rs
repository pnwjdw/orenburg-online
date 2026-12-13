//! Car care and paperwork: dirt and water on the body (§M3, §783), the
//! registration plate (§727), and the commands `/flip`, `/color`, `/plate`,
//! `/vehinfo` and `/wash`.

use super::{PlacedVehicle, WorldVehicles, paint, riding};
use crate::{AuthoritativePlayer, Session, SimError, vehicle_chassis::ChassisTelemetry};
use avian3d::prelude::{AngularVelocity, LinearVelocity, Position, Rotation};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use oren_chat::sim::{ArgumentValue, ParsedCommand};
use oren_mapgen::material::MapMaterial;
use oren_shared::{NetId, PLATE_LETTERS, PlayerId, valid_plate};

const STEP_SECONDS: f32 = 1.0 / oren_shared::SIMULATION_HZ as f32;

/// Dirt and water on one car's body, each 0..=1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Grime {
    pub(crate) dirt: f32,
    pub(crate) wet: f32,
}

/// What the car went through during one step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Exposure {
    /// Horizontal speed, metres per second.
    pub(crate) speed: f32,
    /// Share of the wheels on soil or grass, 0..=1.
    pub(crate) unpaved: f32,
    /// Water film on the road, 0..=1.
    pub(crate) road_water: f32,
    /// Rain intensity, 0..=1.
    pub(crate) rain: f32,
}

impl Grime {
    /// Soil thrown up by the wheels: about a minute at 36 km/h on a dirt
    /// road covers the body.
    const SOIL_PER_METRE: f32 = 0.0015;
    /// Spray from a wet road: about two minutes at 72 km/h.
    const SPRAY_PER_METRE: f32 = 0.0004;
    /// Rain wets the body within a few seconds.
    const WETTING_PER_SECOND: f32 = 0.5;
    /// A wet body dries in about four minutes without rain.
    const DRYING_PER_SECOND: f32 = 0.004;
    /// Rain rinses dirt slowly and only down to a stubborn residue.
    const RINSE_PER_SECOND: f32 = 0.0008;
    const RESIDUE: f32 = 0.2;

    /// Advance by one simulation step.
    pub(crate) fn advance(&mut self, exposure: Exposure) {
        let metres = exposure.speed.max(0.0) * STEP_SECONDS;
        let soil = Self::SOIL_PER_METRE * metres * exposure.unpaved.clamp(0.0, 1.0)
            + Self::SPRAY_PER_METRE * metres * exposure.road_water.clamp(0.0, 1.0);
        self.dirt = (self.dirt + soil).min(1.0);
        let rain = exposure.rain.clamp(0.0, 1.0);
        if rain > 0.05 {
            self.wet = (self.wet + Self::WETTING_PER_SECOND * rain * STEP_SECONDS).min(1.0);
            if self.dirt > Self::RESIDUE {
                self.dirt =
                    (self.dirt - Self::RINSE_PER_SECOND * rain * STEP_SECONDS).max(Self::RESIDUE);
            }
        } else {
            self.wet = (self.wet - Self::DRYING_PER_SECOND * STEP_SECONDS).max(0.0);
        }
    }

    /// Fresh from the wash: clean and wet.
    pub(crate) fn wash(&mut self) {
        self.dirt = 0.0;
        self.wet = 1.0;
    }

    /// Wire and save form.
    pub(crate) fn bytes(self) -> [u8; 2] {
        [self.dirt, self.wet].map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    /// From the wire and save form.
    pub(crate) fn from_bytes(bytes: [u8; 2]) -> Self {
        Self {
            dirt: f32::from(bytes[0]) / 255.0,
            wet: f32::from(bytes[1]) / 255.0,
        }
    }
}

/// Dirt and water for every car this step, from the wheels' ground, speed,
/// road water and rain.
pub(crate) fn advance_grime(world: &mut World) {
    let (rain, road_water) = world
        .get_resource::<oren_env::Environment>()
        .and_then(|environment| environment.climate().ok())
        .map_or((0.0, 0.0), |climate| {
            (climate.air.rain, climate.asphalt.road_wetness())
        });
    let exposures: Vec<(NetId, Exposure)> = world
        .get_resource::<WorldVehicles>()
        .map(|cars| {
            cars.0
                .iter()
                .map(|(&id, car)| {
                    let body = world.get_entity(car.entity).ok();
                    let speed = body
                        .and_then(|body| body.get::<LinearVelocity>())
                        .map_or(0.0, |velocity| velocity.0.x.hypot(velocity.0.z));
                    let unpaved = body.and_then(|body| body.get::<ChassisTelemetry>()).map_or(
                        0.0,
                        |telemetry| {
                            let soil = telemetry
                                .wheels
                                .iter()
                                .filter(|wheel| {
                                    matches!(
                                        wheel.map_material,
                                        Some(MapMaterial::Terrain | MapMaterial::Green)
                                    )
                                })
                                .count();
                            soil as f32 / 4.0
                        },
                    );
                    (
                        id,
                        Exposure {
                            speed,
                            unpaved,
                            road_water,
                            rain,
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(mut cars) = world.get_resource_mut::<WorldVehicles>() {
        for (id, exposure) in exposures {
            if let Some(car) = cars.0.get_mut(&id) {
                car.grime.advance(exposure);
            }
        }
    }
}

fn mix(mut state: u64) -> u64 {
    state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    state ^ (state >> 31)
}

/// A Russian plate `А123ВС` drawn from a number (region 56 is printed apart).
pub(crate) fn plate_from(number: u64) -> String {
    let letter = |n: u64| PLATE_LETTERS[(n % PLATE_LETTERS.len() as u64) as usize];
    let digits = (number >> 8) % 999 + 1;
    format!(
        "{}{digits:03}{}{}",
        letter(number),
        letter(number >> 16),
        letter(number >> 24)
    )
}

/// A plate no other car carries, stable for the car's number.
pub(crate) fn fresh_plate(world: &World, id: NetId) -> String {
    let taken: Vec<&str> = world
        .get_resource::<WorldVehicles>()
        .map(|cars| cars.0.values().map(|car| car.plate.as_str()).collect())
        .unwrap_or_default();
    let mut state = mix(id.get());
    loop {
        let plate = plate_from(state);
        if !taken.contains(&plate.as_str()) {
            return plate;
        }
        state = mix(state);
    }
}

/// Typed plate text in the plate alphabet: Latin lookalikes become the
/// Cyrillic letters, lower case is raised.
pub(crate) fn normalise_plate(text: &str) -> Result<String, SimError> {
    let mapped: String = text
        .trim()
        .chars()
        .map(|c| {
            let upper = c.to_uppercase().next().unwrap_or(c);
            match upper {
                'A' => 'А',
                'B' => 'В',
                'E' => 'Е',
                'K' => 'К',
                'M' => 'М',
                'H' => 'Н',
                'O' => 'О',
                'P' => 'Р',
                'C' => 'С',
                'T' => 'Т',
                'Y' => 'У',
                'X' => 'Х',
                other => other,
            }
        })
        .collect();
    if mapped.is_empty() || !valid_plate(&mapped) {
        return Err(SimError::Gameplay(
            "Номер: до 9 знаков, цифры и буквы А В Е К М Н О Р С Т У Х".into(),
        ));
    }
    Ok(mapped)
}

/// Body colours by name for `/color`.
const COLOURS: [(&str, [u8; 3]); 18] = [
    ("белый", [240, 240, 236]),
    ("черный", [18, 18, 20]),
    ("чёрный", [18, 18, 20]),
    ("серый", [110, 112, 115]),
    ("серебристый", [178, 180, 184]),
    ("красный", [170, 20, 24]),
    ("бордовый", [100, 12, 24]),
    ("вишневый", [120, 10, 30]),
    ("оранжевый", [230, 110, 20]),
    ("желтый", [235, 190, 30]),
    ("жёлтый", [235, 190, 30]),
    ("зеленый", [30, 110, 50]),
    ("зелёный", [30, 110, 50]),
    ("синий", [20, 50, 140]),
    ("голубой", [90, 160, 220]),
    ("фиолетовый", [90, 40, 130]),
    ("коричневый", [90, 55, 30]),
    ("бежевый", [205, 185, 150]),
];

/// A colour by name or `#RRGGBB`.
pub(crate) fn colour(text: &str) -> Result<[u8; 3], SimError> {
    let lower = text.trim().to_lowercase();
    COLOURS
        .iter()
        .find(|(name, _)| *name == lower)
        .map(|(_, rgb)| Ok(*rgb))
        .unwrap_or_else(|| paint(text))
}

fn actor(world: &World) -> Result<(Entity, PlayerId), SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("vehicle command actor"))?;
    let player = world
        .get::<AuthoritativePlayer>(entity)
        .map(|player| player.snapshot.identity.player)
        .ok_or(SimError::Invariant("vehicle command player"))?;
    Ok((entity, player))
}

/// The car the actor sits in, or the nearest within 8 m.
fn target(world: &World) -> Result<NetId, SimError> {
    let (entity, _) = actor(world)?;
    if let Some(id) = riding::seated_vehicle(world, entity) {
        return Ok(id);
    }
    let at = world
        .get::<Position>(entity)
        .ok_or(SimError::Invariant("vehicle command position"))?
        .0;
    world
        .resource::<WorldVehicles>()
        .0
        .iter()
        .filter_map(|(&id, car)| {
            world
                .get::<Position>(car.entity)
                .map(|position| (id, position.0.distance(at)))
        })
        .filter(|(_, distance)| *distance < 8.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id)
        .ok_or_else(|| SimError::Gameplay("Рядом нет машины".into()))
}

/// The targeted car, refused when it belongs to someone else.
fn own_target(world: &World) -> Result<NetId, SimError> {
    let id = target(world)?;
    let (_, player) = actor(world)?;
    let owner = world
        .resource::<WorldVehicles>()
        .0
        .get(&id)
        .map(|car| car.owner)
        .ok_or(SimError::Invariant("vehicle command target"))?;
    if owner != player {
        return Err(SimError::Gameplay("Это не ваша машина".into()));
    }
    Ok(id)
}

fn placed(world: &mut World, id: NetId) -> Result<&mut PlacedVehicle, SimError> {
    world
        .resource_mut::<WorldVehicles>()
        .into_inner()
        .0
        .get_mut(&id)
        .ok_or(SimError::Invariant("vehicle command car"))
}

fn text_argument(command: &ParsedCommand) -> Result<&str, SimError> {
    match command.arguments() {
        [ArgumentValue::Text(text)] => Ok(text),
        _ => Err(SimError::Invariant("vehicle command text argument")),
    }
}

/// `/fix` also takes the dirt off (§783).
pub(crate) fn clean_body(world: &mut World, body: Entity) {
    if let Some(mut cars) = world.get_resource_mut::<WorldVehicles>()
        && let Some(car) = cars.0.values_mut().find(|car| car.entity == body)
    {
        car.grime.dirt = 0.0;
    }
}

/// `/flip`: stand the car on its wheels where it is, keeping its heading.
pub(crate) fn flip(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let id = target(world)?;
    let entity = placed(world, id)?.entity;
    let mut body = world
        .get_entity_mut(entity)
        .map_err(|_| SimError::Invariant("flip vehicle entity"))?;
    let rotation = body
        .get::<Rotation>()
        .ok_or(SimError::Invariant("flip rotation"))?
        .0;
    let forward = rotation * Vec3::NEG_Z;
    let heading = if forward.x.hypot(forward.z) > 1e-3 {
        (-forward.x).atan2(-forward.z)
    } else {
        let up = rotation * Vec3::Y;
        up.x.atan2(up.z)
    };
    let upright = Quat::from_rotation_y(heading);
    if let Some(mut position) = body.get_mut::<Position>() {
        position.0.y += 0.8;
    }
    if let Some(mut turn) = body.get_mut::<Rotation>() {
        turn.0 = upright;
    }
    if let Some(mut velocity) = body.get_mut::<LinearVelocity>() {
        velocity.0 = Vec3::ZERO;
    }
    if let Some(mut spin) = body.get_mut::<AngularVelocity>() {
        spin.0 = Vec3::ZERO;
    }
    Ok("Машина поставлена на колёса".into())
}

/// `/color <цвет>`: repaint your car.
pub(crate) fn recolour(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let rgb = colour(text_argument(command)?)?;
    let id = own_target(world)?;
    placed(world, id)?.paint = Some(rgb);
    Ok(format!(
        "Машина перекрашена в #{:02X}{:02X}{:02X}",
        rgb[0], rgb[1], rgb[2]
    ))
}

/// `/plate <текст>`: a new registration number for your car.
pub(crate) fn replate(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    let plate = normalise_plate(text_argument(command)?)?;
    let id = own_target(world)?;
    let taken = world
        .resource::<WorldVehicles>()
        .0
        .iter()
        .any(|(&other, car)| other != id && car.plate == plate);
    if taken {
        return Err(SimError::Gameplay(
            "Такой номер уже есть у другой машины".into(),
        ));
    }
    placed(world, id)?.plate.clone_from(&plate);
    Ok(format!("Новый номер: {plate} 56"))
}

/// `/wash`: clean the body (it stays wet for a while).
pub(crate) fn wash(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let id = target(world)?;
    placed(world, id)?.grime.wash();
    Ok("Машина помыта".into())
}

/// `/vehinfo`: specifications and condition of the car.
pub(crate) fn info(world: &mut World, _: &ParsedCommand) -> Result<String, SimError> {
    let id = target(world)?;
    let (model, plate, grime, entity) = {
        let car = world
            .resource::<WorldVehicles>()
            .0
            .get(&id)
            .ok_or(SimError::Invariant("vehinfo car"))?;
        (car.model.clone(), car.plate.clone(), car.grime, car.entity)
    };
    let stock = super::stock_definition(world, &model)?;
    let handling = &stock.handling;
    let drive = match handling.drive {
        oren_vehicles::DriveLayout::Fwd => "передний",
        oren_vehicles::DriveLayout::Rwd => "задний",
        oren_vehicles::DriveLayout::Awd { .. } => "полный",
    };
    let mut lines = vec![format!(
        "{} № {}, номер {plate} 56. Масса {:.0} кг, мощность {:.0} кВт ({:.0} л.с.), привод {drive}, передач {}.",
        model.as_str(),
        id.get(),
        handling.mass_kg,
        handling.peak_power_kw,
        handling.peak_power_kw * 1.3596,
        handling.forward_gears,
    )];
    if let Some(damage) = world.get::<crate::vehicle_damage::VehicleDamage>(entity) {
        let state = damage.state(id);
        let broken_glass = state.glass.iter().filter(|glass| **glass == 0).count();
        let cracked_glass = state
            .glass
            .iter()
            .filter(|glass| **glass > 0 && **glass < 70)
            .count();
        let lost_parts = state.parts.iter().filter(|part| **part == 0).count();
        lines.push(format!(
            "Двигатель {}%, радиатор {}%, оторвано деталей {lost_parts}, стёкол разбито {broken_glass}, треснуло {cracked_glass}, фар разбито {}, пробито шин {}.",
            state.engine / 10,
            state.radiator,
            state.lights.count_ones(),
            state.tires.count_ones(),
        ));
    }
    lines.push(format!(
        "Грязь {:.0}%, {}.",
        grime.dirt * 100.0,
        if grime.wet > 0.3 {
            "мокрая"
        } else {
            "сухая"
        }
    ));
    Ok(lines.join(" "))
}
