//! Fixed-step runway measurements for the stock chassis catalogue.
use super::*;
use bevy_app::FixedUpdate;
use oren_vehicles::{PerformanceTargets, StockChassis, VehicleId, physics::RoadFriction};
use serde::Serialize;
use std::error::Error;

const HZ: f32 = 60.0;
const ACCELERATION_STEPS: usize = 6000;
const STOP_STEPS: usize = 900;
const STOP_SPEED_MPS: f32 = 0.65;
const THROTTLE: oren_shared::VehicleInput = oren_shared::VehicleInput {
    throttle: 1.0,
    brake: 0.0,
    steering: 0.0,
    handbrake: false,
};

/// Measurements obtained only from the fixed-step body, wheels and powertrain.
#[derive(Debug, Clone, Serialize)]
pub struct PerformanceRun {
    /// The installed id and author model identity.
    pub id: VehicleId,
    /// SHA of precisely the model used to extract the chassis.
    pub model_sha256: String,
    /// Exact target values from the installed handling data.
    pub targets: PerformanceTargets,
    /// Crossing time for the authored measurement speed.
    pub acceleration_seconds: Option<f32>,
    /// Speed after sustained full throttle on the runway.
    pub settled_speed_kmh: f32,
    /// Highest speed actually sampled on the runway.
    pub peak_speed_kmh: f32,
    /// Maximum sideways ground speed while the driver holds the accelerator.
    pub acceleration_peak_side_speed_kmh: f32,
    /// Wheels supporting the body just before the engine is started.
    pub parked_wheel_contacts: usize,
    /// Fraction of static vehicle weight carried by the springs before the run.
    pub parked_spring_weight_fraction: f64,
    /// Distance along the ground between test speed and the slow-stop threshold.
    pub braking_distance_m: Option<f32>,
    /// Measured ground speed when the driver first pressed the brake.
    pub braking_start_speed_kmh: Option<f32>,
    /// Maximum sideways ground speed after the brake pedal is pressed.
    pub braking_peak_side_speed_kmh: f32,
}

impl PerformanceRun {
    /// All three measured values must exist and stay within the stated tolerance.
    pub fn meets_declared_targets(&self) -> bool {
        self.acceleration_seconds
            .zip(self.braking_distance_m)
            .is_some_and(|(acceleration, braking)| {
                self.braking_peak_side_speed_kmh <= self.targets.measurement_speed_kmh * 0.10
                    && self.acceleration_peak_side_speed_kmh
                        <= self.targets.measurement_speed_kmh * 0.10
                    && [
                        (acceleration, self.targets.acceleration_seconds),
                        (self.settled_speed_kmh, self.targets.top_speed_kmh),
                        (braking, self.targets.braking_distance_m),
                    ]
                    .into_iter()
                    .all(|(actual, target)| (actual / target - 1.0).abs() <= 0.10)
            })
    }
}

/// Measure any supported installed chassis under the same dry-road conditions.
pub fn measure_stock_performance(
    stock: &StockChassis,
    grip: RoadFriction,
) -> Result<PerformanceRun, Box<dyn Error>> {
    measure_on_runway(stock, grip, sample)
}

fn measure_on_runway(
    stock: &StockChassis,
    grip: RoadFriction,
    mut advance: impl FnMut(&mut World, Entity) -> Result<Sample, Box<dyn Error>>,
) -> Result<PerformanceRun, Box<dyn Error>> {
    let tandem = stock.tandem_axle();
    if !stock.auxiliary_wheels.is_empty() && tandem.is_none() {
        return Err("Нет подтверждённой геометрии дополнительных колёс".into());
    }
    let mut app = App::new();
    app.add_plugins((
        crate::physics::AuthoritativePhysicsPlugin::new(
            oren_characters::sim::CharacterDefinition::bundled()?,
        )?,
        VehicleChassisPlugin,
    ));
    app.finish();
    app.cleanup();
    let world = app.world_mut();
    let runway = world
        .spawn((
            VehicleRoad,
            RigidBody::Static,
            Collider::cuboid(8000.0, 0.2, 30_000.0),
            Position(Vec3::new(0.0, -0.1, -7500.0)),
            Rotation(Quat::IDENTITY),
        ))
        .id();
    set_road_grip(world, runway, grip)?;
    let spawn = |world: &mut World| -> Result<Entity, Box<dyn Error>> {
        let body = spawn_stock_chassis(
            world,
            &stock.handling,
            stock.wheel_centres.map(Vec3::from_array),
            stock.body_bounds.map(Vec3::from_array),
            Vec3::Y * 0.10,
            Quat::IDENTITY,
            [tandem, stock.front_middle_geometry],
        )?;
        for _ in 0..120 {
            sample(world, body)?;
        }
        Ok(body)
    };
    let body = spawn(world)?;
    let telemetry = world
        .get::<ChassisTelemetry>(body)
        .ok_or("Нет телеметрии стоянки")?;
    let wheels = telemetry
        .wheels
        .iter()
        .chain(telemetry.middle.iter().flatten())
        .chain(telemetry.front_middle.iter().flatten());
    let parked_wheel_contacts = wheels
        .clone()
        .filter(|wheel| wheel.status == ContactStatus::Supported)
        .count();
    let parked_spring_weight_fraction = wheels.map(|wheel| wheel.normal_load_n).sum::<f64>()
        / (f64::from(stock.handling.mass_kg) * 9.81);
    set_powertrain_controls(world, body, true, THROTTLE)?;
    let targets = stock.handling.targets;
    let threshold = targets.measurement_speed_kmh / 3.6;
    let mut acceleration_seconds = None;
    let mut peak_speed = 0.0_f32;
    let mut peak_side_speed = 0.0_f32;
    let mut previous = sample_read(world, body)?;
    for index in 0..ACCELERATION_STEPS {
        let current = advance(world, body)?;
        if acceleration_seconds.is_none()
            && current.speed >= threshold
            && previous.speed < threshold
        {
            let fraction = (threshold - previous.speed) / (current.speed - previous.speed);
            acceleration_seconds = Some((index as f32 + fraction) / HZ);
        }
        peak_speed = peak_speed.max(current.speed);
        peak_side_speed = peak_side_speed.max(current.side_speed);
        previous = current;
    }
    let settled_speed_kmh = previous.speed * 3.6;
    let mut braking = BrakingRun::default();
    if acceleration_seconds.is_some() {
        world.despawn(body);
        let body = spawn(world)?;
        braking = brake_from_test_speed(world, body, threshold, &mut advance)?;
    }
    Ok(PerformanceRun {
        id: stock.id.clone(),
        model_sha256: stock.model_sha256.clone(),
        targets,
        acceleration_seconds,
        settled_speed_kmh,
        peak_speed_kmh: peak_speed * 3.6,
        acceleration_peak_side_speed_kmh: peak_side_speed * 3.6,
        parked_wheel_contacts,
        parked_spring_weight_fraction,
        braking_distance_m: braking.distance,
        braking_start_speed_kmh: braking.start_speed.map(|speed| speed * 3.6),
        braking_peak_side_speed_kmh: braking.peak_side_speed * 3.6,
    })
}

#[derive(Default)]
struct BrakingRun {
    start_speed: Option<f32>,
    distance: Option<f32>,
    peak_side_speed: f32,
}

fn brake_from_test_speed(
    world: &mut World,
    body: Entity,
    threshold: f32,
    advance: &mut impl FnMut(&mut World, Entity) -> Result<Sample, Box<dyn Error>>,
) -> Result<BrakingRun, Box<dyn Error>> {
    set_powertrain_controls(world, body, true, THROTTLE)?;
    let mut result = BrakingRun::default();
    for _ in 0..ACCELERATION_STEPS {
        let current = advance(world, body)?;
        if current.road_speed >= threshold {
            result.start_speed = Some(current.road_speed);
            break;
        }
    }
    if result.start_speed.is_none() {
        return Ok(result);
    }
    set_powertrain_controls(
        world,
        body,
        // Keep service braking applied without switching to reverse at rest.
        false,
        oren_shared::VehicleInput {
            brake: 1.0,
            ..Default::default()
        },
    )?;
    let mut previous = sample_read(world, body)?;
    let mut distance = 0.0;
    for _ in 0..STOP_STEPS {
        let current = advance(world, body)?;
        result.peak_side_speed = result.peak_side_speed.max(current.side_speed);
        let step_distance = current.position.distance(previous.position);
        if current.road_speed <= STOP_SPEED_MPS {
            let fraction =
                (previous.road_speed - STOP_SPEED_MPS) / (previous.road_speed - current.road_speed);
            result.distance = Some(distance + step_distance * fraction);
            break;
        }
        distance += step_distance;
        previous = current;
    }
    Ok(result)
}

#[derive(Clone, Copy)]
struct Sample {
    speed: f32,
    road_speed: f32,
    side_speed: f32,
    position: Vec3,
}

fn sample(world: &mut World, entity: Entity) -> Result<Sample, Box<dyn Error>> {
    world.run_schedule(FixedUpdate);
    world.clear_trackers();
    sample_read(world, entity)
}

fn sample_read(world: &World, entity: Entity) -> Result<Sample, Box<dyn Error>> {
    let body = world.get_entity(entity)?;
    let actual = body
        .get::<ChassisTelemetry>()
        .ok_or("Нет телеметрии измерения")?;
    if let Some(error) = &actual.failure {
        return Err(error.clone().into());
    }
    let position = body.get::<Position>().ok_or("Нет позиции")?.0;
    let velocity = body.get::<LinearVelocity>().ok_or("Нет скорости")?.0;
    let rotation = body.get::<Rotation>().ok_or("Нет ориентации")?.0;
    if !position.is_finite()
        || !velocity.is_finite()
        || !rotation.is_finite()
        || position.y < -0.50
        || (rotation * Vec3::Y).y < 0.2
    {
        return Err("Шасси потеряло устойчивую опору на испытательной дороге".into());
    }
    let direction = (rotation * Vec3::NEG_Z).with_y(0.0).normalize_or_zero();
    let road_velocity = velocity.with_y(0.0);
    Ok(Sample {
        speed: direction.dot(road_velocity),
        road_speed: road_velocity.length(),
        side_speed: direction.cross(road_velocity).length(),
        position: position.with_y(0.0),
    })
}
