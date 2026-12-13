//! Explicit chassis with four independent ray springs and optional rotating tires.
//!
//! Engine input is installed explicitly on driven chassis.
//! Register after AuthoritativePhysicsPlugin. Ordinary startup remains unchanged
//! until `spawn` is explicitly called. Dynamic vehicles are not yet registered
//! as character support surfaces; this phase is exercised in headless fixtures.

mod config;
mod performance;
mod powertrain;
mod rolling;
mod step;
mod surfaces;

use avian3d::{collider_tree::ColliderTreeSystems, prelude::*};
use bevy_app::{App, Plugin};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
pub use config::ChassisConfig;
pub use performance::{PerformanceRun, measure_stock_performance};
pub use powertrain::{Powertrain, enable_powertrain, set_powertrain_controls};
pub use rolling::{
    RoadGrip, RoadGripSource, RollingTelemetry, RollingWheels, WheelCommands, WheelDynamics,
    enable_wheels, set_road_grip, set_wheel_commands,
};
pub(crate) use surfaces::advance_road_weather;
pub use surfaces::{
    RoadSurfaces, SurfaceBinding, SurfaceDefinitions, SurfaceMaterialStamp, SurfaceProfile,
    set_road_wetness,
};

/// Configuration/state rejected without substituting a force or a physical pose.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ChassisError {
    /// Invalid authored numerical input.
    #[error("Некорректный параметр шасси: {0}")]
    Invalid(&'static str),
    /// Authoritative runtime contract or finite calculation failed.
    #[error("Ошибка расчёта шасси: {0}")]
    Runtime(String),
}

/// Explicit test/custom road marker. ArenaBody surfaces are eligible as well.
/// It grants suspension support only when the owning rigid body is Static.
#[derive(Component)]
pub struct VehicleRoad;

/// Why the closest physical collider did or did not provide suspension support.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContactStatus {
    /// No collider inside the finite ray length.
    #[default]
    Air,
    /// A valid static road contributes a unilateral spring/damper force.
    Supported,
    /// Ray starts inside geometry; rigid-body collision must resolve it.
    Inside,
    /// Closest face is too steep or faces away from the suspension direction.
    Steep,
    /// Closest body is not an explicitly supported static road.
    Unsupported,
}

/// Per-wheel evidence sampled before the current solver step; order FL/FR/RL/RR.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelTelemetry {
    /// Exact baked surface of the selected verified map triangle, if this is a city contact.
    pub map_material: Option<oren_mapgen::material::MapMaterial>,
    /// Result of closest-hit classification; never a farther hidden floor.
    pub status: ContactStatus,
    /// Actual collider, independent of its rigid-body parent.
    pub collider: Option<Entity>,
    /// Actual ray origin at the chassis-local suspension hardpoint.
    pub origin: Vec3,
    /// Actual ray hit and normal (zero when no hit).
    pub point: Vec3,
    /// World-space outward contact normal.
    pub normal: Vec3,
    /// Ray-based spring length excluding the fixed tire radius.
    pub length_m: f64,
    /// Compression relative to unloaded rest length.
    pub compression_m: f64,
    /// Signed time derivative of spring length, positive in extension.
    pub extension_speed_mps: f64,
    /// Applied suspension force magnitude along chassis up, in newtons.
    pub support_n: f64,
    /// Its projection onto the actual road normal, for later tire integration.
    pub normal_load_n: f64,
    /// Actual combined suspension/tire force passed to Avian, without dt.
    pub force: Vec3,
    /// Length below the configured bump stop; body collision is still active.
    pub bottomed_out: bool,
    /// Native wheel/tire step; absent unless rotating wheels were explicitly enabled.
    pub rolling: Option<RollingTelemetry>,
}

/// Bounded continuous diagnostics, not a replacement for the authoritative pose.
#[derive(Component, Clone, Debug, Default)]
pub struct ChassisTelemetry {
    /// Number of successful force evaluations on actual physics steps.
    pub step: u64,
    /// Actual Time<Physics> delta used by the solver.
    pub dt_seconds: f64,
    /// Four actual contacts, including rejected closest blockers.
    pub wheels: [WheelTelemetry; 4],
    /// Both additional positions when the original truck has a middle axle.
    pub middle: Option<[WheelTelemetry; 2]>,
    /// Front middle pair when the original chassis has a fourth axle.
    pub front_middle: Option<[WheelTelemetry; 2]>,
    /// First failure remains latched; caller must treat it as scenario failure.
    pub failure: Option<String>,
}

#[derive(Component)]
struct PassiveChassis(ChassisConfig);

pub(crate) struct WheelArticulation {
    pub primary: [oren_shared::VehicleWheelPose; 4],
    pub middle: Option<[oren_shared::VehicleWheelPose; 2]>,
    pub front_middle: Option<[oren_shared::VehicleWheelPose; 2]>,
}

pub(crate) fn wheel_poses(body: &EntityRef<'_>) -> Option<WheelArticulation> {
    let chassis = &body.get::<PassiveChassis>()?.0;
    let wheels = body.get::<RollingWheels>()?;
    let telemetry = body.get::<ChassisTelemetry>()?;
    let spring = &chassis.spring;
    let stock_length = chassis.stock_spring_length();
    let pose = |index, contact: WheelTelemetry| {
        let (spin, spin_rate, steer) = wheels.motion_at(index);
        let length = if contact.status == ContactStatus::Supported {
            contact
                .length_m
                .clamp(spring.minimum_length_m, spring.maximum_length_m)
        } else {
            spring.maximum_length_m
        };
        oren_shared::VehicleWheelPose {
            spin: spin as f32,
            spin_rate: spin_rate as f32,
            steer,
            lift: (stock_length - length) as f32,
        }
    };
    Some(WheelArticulation {
        primary: std::array::from_fn(|index| pose(index, telemetry.wheels[index])),
        middle: telemetry
            .middle
            .map(|[left, right]| [pose(4, left), pose(5, right)]),
        front_middle: telemetry
            .front_middle
            .map(|[left, right]| [pose(6, left), pose(7, right)]),
    })
}

/// Runs once per PhysicsSchedule, after current collider bounds and before solver integration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct VehicleSuspensionStep;

/// Registers only systems; it never inserts a car into a stock simulation.
pub struct VehicleChassisPlugin;
impl Plugin for VehicleChassisPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(
            PhysicsSchedule,
            VehicleSuspensionStep
                .after(ColliderTreeSystems::UpdateAabbs)
                .after(oren_characters::sim::CharacterMotorStep)
                .before(BroadPhaseSystems::CollectCollisions),
        )
        .add_systems(
            PhysicsSchedule,
            step::suspension.in_set(VehicleSuspensionStep),
        );
    }
}

/// Attach a stock model's measured four-wheel chassis to the physical world.
/// The engine is stopped until the driver starts it through the controls API.
pub fn spawn_stock(
    world: &mut World,
    handling: &oren_vehicles::Handling,
    wheel_centres: [Vec3; 4],
    body_bounds: [Vec3; 2],
    position: Vec3,
    rotation: Quat,
) -> Result<Entity, ChassisError> {
    spawn_stock_chassis(
        world,
        handling,
        wheel_centres,
        body_bounds,
        position,
        rotation,
        [None, None],
    )
}

pub(crate) fn spawn_stock_chassis(
    world: &mut World,
    handling: &oren_vehicles::Handling,
    wheel_centres: [Vec3; 4],
    body_bounds: [Vec3; 2],
    position: Vec3,
    rotation: Quat,
    middle: [Option<oren_vehicles::AuxiliaryGeometry>; 2],
) -> Result<Entity, ChassisError> {
    let chassis = stock_config(handling, wheel_centres, body_bounds, middle)?;
    let tires = WheelDynamics::from_handling(&chassis, handling);
    tires.validate(&chassis)?;
    let body = spawn(world, &chassis, position, rotation)?;
    if let Err(error) =
        enable_wheels(world, body, &tires).and_then(|()| enable_powertrain(world, body, handling))
    {
        world.despawn(body);
        return Err(error);
    }
    Ok(body)
}

pub(super) fn stock_config(
    handling: &oren_vehicles::Handling,
    wheel_centres: [Vec3; 4],
    body_bounds: [Vec3; 2],
    middle: [Option<oren_vehicles::AuxiliaryGeometry>; 2],
) -> Result<ChassisConfig, ChassisError> {
    ChassisConfig::from_stock_geometry(handling, wheel_centres, body_bounds)?
        .with_middle_axles(middle)
}

/// Spawn one validated dynamic chassis at a world pose. The root follows the
/// generated model's ground-centred rest origin, not the collider or mass centre.
/// Invalid input leaves the world untouched. No startup system calls this API.
pub fn spawn(
    world: &mut World,
    config: &ChassisConfig,
    position: Vec3,
    rotation: Quat,
) -> Result<Entity, ChassisError> {
    config.validate()?;
    if !position.is_finite()
        || !rotation.is_finite()
        || (rotation.length_squared() - 1.0).abs() > 1e-4
    {
        return Err(ChassisError::Invalid("spawn pose"));
    }
    let size = Vec3::from_array(config.collider_size_m);
    let collider = Collider::compound(vec![(
        Vec3::from_array(config.collider_center_m),
        Quat::IDENTITY,
        Collider::cuboid(size.x, size.y, size.z),
    )]);
    let inertia = AngularInertia::try_new(Vec3::from_array(config.inertia_kg_m2))
        .map_err(|error| ChassisError::Runtime(format!("{error:?}")))?;
    let mounts = config.mounts_m.map(Vec3::from_array);
    Ok(world
        .spawn((
            crate::vehicle_damage::VehicleDamage::new(
                size,
                Vec3::from_array(config.collider_center_m),
                mounts,
            ),
            PassiveChassis(config.clone()),
            ChassisTelemetry::default(),
            RigidBody::Dynamic,
            collider,
            Position(position),
            Rotation(rotation.normalize()),
            Mass(config.mass_kg),
            CenterOfMass(Vec3::from_array(config.center_of_mass_m)),
            inertia,
            NoAutoMass,
            NoAutoAngularInertia,
            NoAutoCenterOfMass,
        ))
        .id())
}
