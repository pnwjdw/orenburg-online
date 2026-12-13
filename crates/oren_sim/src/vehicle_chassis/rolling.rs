//! Explicit rotating-wheel opt-in. No engine, input binding, surface guessing,
//! moving-road support, unsprung-mass solver or visual animation is installed.

mod advance;
mod parking;

use super::*;
use oren_shared::SurfaceKey;
use oren_vehicles::{
    DriveLayout, SteeringAxle, TireGrip,
    physics::{RoadFriction, TireForce, TireParameters, wheel::WheelParameters},
};

/// Data for FL/FR/RL/RR; the radius must match the suspension's actual radius.
#[derive(Clone, Debug, PartialEq)]
pub struct WheelDynamics {
    /// Per-wheel inertia and constitutive tire data, in SI units.
    pub wheels: [WheelParameters; 4],
    /// Actual parameters of both middle wheels, when the chassis has a third axle.
    pub middle: Option<[WheelParameters; 2]>,
    /// Actual wheel parameters of the second front pair on a four-axle chassis.
    pub front_middle: Option<[WheelParameters; 2]>,
    /// Explicit authored steering travel; positive command steers right.
    pub maximum_steering_radians: f32,
    tire_grip: TireGrip,
}

impl WheelDynamics {
    pub(super) fn from_handling(
        chassis: &ChassisConfig,
        handling: &oren_vehicles::Handling,
    ) -> Self {
        let mass_scale = f64::from(chassis.mass_kg) / 1250.0 * 4.0 / chassis.wheel_count() as f64;
        let mut dynamics = Self::sedan_phase_b(chassis);
        dynamics.maximum_steering_radians = handling.steering_lock_degrees.to_radians();
        dynamics.tire_grip = handling.tire_grip;
        for wheel in dynamics
            .wheels
            .iter_mut()
            .chain(dynamics.middle.iter_mut().flatten())
            .chain(dynamics.front_middle.iter_mut().flatten())
        {
            wheel.inertia_kg_m2 *= mass_scale * (wheel.tire.radius_m / 0.31).powi(2);
            wheel.tire.longitudinal_stiffness_n *= mass_scale;
            wheel.tire.cornering_stiffness_n_per_rad *= mass_scale;
        }
        for wheel in dynamics.wheels[2..]
            .iter_mut()
            .chain(dynamics.middle.iter_mut().flatten())
        {
            wheel.tire.cornering_stiffness_n_per_rad *= handling.rear_cornering_stiffness;
        }
        dynamics
    }

    /// Initial numerical fixture for the generated sedan, not measured handling.
    pub fn sedan_phase_b(chassis: &ChassisConfig) -> Self {
        let parameters = |radius| WheelParameters {
            inertia_kg_m2: 1.2,
            tire: TireParameters {
                radius_m: f64::from(radius),
                longitudinal_stiffness_n: 40_000.0,
                cornering_stiffness_n_per_rad: 20_000.0,
                reference_speed_mps: 2.0,
            },
        };
        Self {
            wheels: std::array::from_fn(|index| parameters(chassis.wheel_radius(index))),
            middle: chassis.middle_axle.map(|axle| axle.radii_m.map(parameters)),
            front_middle: chassis
                .front_middle_axle
                .map(|axle| axle.radii_m.map(parameters)),
            maximum_steering_radians: 0.6,
            tire_grip: TireGrip::default(),
        }
    }

    fn parameters(&self) -> impl Iterator<Item = WheelParameters> {
        self.wheels
            .into_iter()
            .chain(self.middle.into_iter().flatten())
            .chain(self.front_middle.into_iter().flatten())
    }

    /// Reject invalid authoring before inserting a component or changing a wheel.
    pub fn validate(&self, chassis: &ChassisConfig) -> Result<(), ChassisError> {
        chassis.validate()?;
        if !self.maximum_steering_radians.is_finite()
            || !(0.0..=1.2).contains(&self.maximum_steering_radians)
        {
            return Err(ChassisError::Invalid("steering travel"));
        }
        if self.middle.is_some() != chassis.middle_axle.is_some()
            || self.front_middle.is_some() != chassis.front_middle_axle.is_some()
        {
            return Err(ChassisError::Invalid("middle wheel count"));
        }
        for (wheel, (_, radius)) in self.parameters().zip(chassis.wheel_geometry()) {
            wheel
                .tire
                .validate()
                .map_err(|_| ChassisError::Invalid("tire data"))?;
            if !wheel.inertia_kg_m2.is_finite()
                || !(0.01..=1000.0).contains(&wheel.inertia_kg_m2)
                || wheel.tire.radius_m != f64::from(radius)
                || wheel.tire.longitudinal_stiffness_n > 1e8
                || wheel.tire.cornering_stiffness_n_per_rad > 1e8
                || !(0.1..=20.0).contains(&wheel.tire.reference_speed_mps)
            {
                return Err(ChassisError::Invalid("wheel inertia/radius/tire range"));
            }
        }
        Ok(())
    }
}

/// Explicit axle commands. No throttle map, differential, ABS or auto braking.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WheelCommands {
    /// Signed moments, positive towards the car's forward direction (-Z).
    pub drive_nm: [f64; 4],
    /// Nonnegative capacities; the wheel solver chooses signed actual braking.
    pub brake_capacity_nm: [f64; 4],
    /// Positive turns right; zero preserves each chassis-local forward direction.
    pub steering_radians: [f32; 4],
    /// Signed drive moment for the two additional rear wheels.
    pub middle_drive_nm: [f64; 2],
    /// Capacities for the two additional rear brakes.
    pub middle_brake_capacity_nm: [f64; 2],
    /// Drive moments for the two additional front wheels.
    pub front_middle_drive_nm: [f64; 2],
    /// Capacities for the two additional front brakes.
    pub front_middle_brake_capacity_nm: [f64; 2],
    /// Steering relative to the chassis for the additional front pair.
    pub front_middle_steering_radians: [f32; 2],
}

impl WheelCommands {
    /// Convert a signed drive moment and turn command to four explicit wheel
    /// inputs. Both steering layouts use the driver's positive-right convention.
    pub fn from_axles(
        drive: DriveLayout,
        steering: SteeringAxle,
        drive_nm: f32,
        turn_radians: f32,
        brake_capacity_nm: [f64; 4],
    ) -> Result<Self, ChassisError> {
        let torque = drive
            .distribute(drive_nm)
            .map_err(|_| ChassisError::Invalid("axle torque"))?;
        if !turn_radians.is_finite() {
            return Err(ChassisError::Invalid("steering command"));
        }
        let front = f64::from(torque.front_nm) * 0.5;
        let rear = f64::from(torque.rear_nm) * 0.5;
        let steering_radians = match steering {
            SteeringAxle::Front => [turn_radians, turn_radians, 0.0, 0.0],
            SteeringAxle::Rear => [0.0, 0.0, -turn_radians, -turn_radians],
        };
        Ok(Self {
            drive_nm: [front, front, rear, rear],
            brake_capacity_nm,
            steering_radians,
            ..Self::default()
        })
    }

    pub(super) fn wheel(&self, index: usize) -> (f64, f64, f32) {
        if index < 4 {
            (
                self.drive_nm[index],
                self.brake_capacity_nm[index],
                self.steering_radians[index],
            )
        } else if index < 6 {
            (
                self.middle_drive_nm[index - 4],
                self.middle_brake_capacity_nm[index - 4],
                0.0,
            )
        } else {
            (
                self.front_middle_drive_nm[index - 6],
                self.front_middle_brake_capacity_nm[index - 6],
                self.front_middle_steering_radians[index - 6],
            )
        }
    }

    fn validate(&self, config: &WheelDynamics) -> Result<(), ChassisError> {
        if config.middle.is_none()
            && (self.middle_drive_nm != [0.0; 2] || self.middle_brake_capacity_nm != [0.0; 2])
        {
            return Err(ChassisError::Invalid("command for absent middle axle"));
        }
        if config.front_middle.is_none()
            && (self.front_middle_drive_nm != [0.0; 2]
                || self.front_middle_brake_capacity_nm != [0.0; 2]
                || self.front_middle_steering_radians != [0.0; 2])
        {
            return Err(ChassisError::Invalid(
                "command for absent front middle axle",
            ));
        }
        for (index, _) in config.parameters().enumerate() {
            let (drive, brake, steering) = self.wheel(index);
            if !drive.is_finite()
                || drive.abs() > 100_000.0
                || !brake.is_finite()
                || !(0.0..=100_000.0).contains(&brake)
                || !steering.is_finite()
                || steering.abs() > config.maximum_steering_radians
            {
                return Err(ChassisError::Invalid("wheel command"));
            }
        }
        Ok(())
    }
}

/// Wheel state only exists after an explicit enable call; fields cannot be
/// overwritten by a caller bypassing validation. Positive angle rotates about
/// negative contact-right (the generated wheel's +X animation needs -angle).
#[derive(Component, Clone, Debug, PartialEq)]
pub struct RollingWheels {
    config: WheelDynamics,
    commands: WheelCommands,
    speed: [f64; 8],
    angle: [f64; 8],
    shear: [parking::Tread; 8],
    /// Per-wheel grip factor from damage: a punctured tyre rides on the rim.
    pub(crate) grip_scale: [f32; 8],
}

impl RollingWheels {
    pub(super) fn steering_limit_radians(&self) -> f32 {
        self.config.maximum_steering_radians
    }

    pub(super) fn grip_on(&self, wheel: usize, mut grip: RoadGrip) -> RoadGrip {
        let damage = f64::from(self.grip_scale.get(wheel).copied().unwrap_or(1.0));
        grip.friction.longitudinal *= self.config.tire_grip.longitudinal * damage;
        grip.friction.lateral *= self.config.tire_grip.lateral * damage;
        grip
    }

    pub(super) fn drive_with(&mut self, commands: WheelCommands) -> Result<(), ChassisError> {
        commands.validate(&self.config)?;
        self.commands = commands;
        Ok(())
    }

    /// Actual accepted angular velocities, not chassis speed divided by radius.
    pub fn angular_speeds_rad_s(&self) -> [f64; 4] {
        let [fl, fr, rl, rr, ..] = self.speed;
        [fl, fr, rl, rr]
    }

    pub(super) fn middle_radii(&self) -> Option<[f64; 2]> {
        self.config
            .middle
            .map(|wheels| wheels.map(|wheel| wheel.tire.radius_m))
    }

    pub(super) fn front_middle_radii(&self) -> Option<[f64; 2]> {
        self.config
            .front_middle
            .map(|wheels| wheels.map(|wheel| wheel.tire.radius_m))
    }

    /// Rotational inertia expressed as mass at each wheel's actual rolling radius.
    pub(super) fn equivalent_wheel_masses(&self) -> [f64; 8] {
        let mut wheels = self.config.parameters();
        std::array::from_fn(|_| {
            wheels.next().map_or(0.0, |wheel| {
                wheel.inertia_kg_m2 / wheel.tire.radius_m.powi(2)
            })
        })
    }

    pub(super) fn motion_at(&self, index: usize) -> (f64, f64, f32) {
        (
            self.angle[index],
            self.speed[index],
            self.commands.wheel(index).2,
        )
    }

    /// Bounded rendering angles in [0, 2*pi); winding count is not retained.
    pub fn angles_radians(&self) -> [f64; 4] {
        let [fl, fr, rl, rr, ..] = self.angle;
        [fl, fr, rl, rr]
    }
    /// Last validated explicit commands.
    pub fn commands(&self) -> WheelCommands {
        self.commands
    }
}

/// Enable four initially stationary rotating wheels on one already spawned body.
/// Re-enabling is rejected, so an accidental call cannot reset live wheel clocks.
pub fn enable_wheels(
    world: &mut World,
    body: Entity,
    config: &WheelDynamics,
) -> Result<(), ChassisError> {
    let chassis = world
        .get::<PassiveChassis>(body)
        .ok_or(ChassisError::Invalid("not a chassis"))?;
    config.validate(&chassis.0)?;
    if world.get::<RollingWheels>(body).is_some()
        || world
            .get::<ChassisTelemetry>(body)
            .is_none_or(|t| t.failure.is_some())
    {
        return Err(ChassisError::Invalid(
            "wheels already enabled or failed chassis",
        ));
    }
    world.entity_mut(body).insert(RollingWheels {
        config: config.clone(),
        commands: WheelCommands::default(),
        speed: [0.0; 8],
        angle: [0.0; 8],
        shear: Default::default(),
        grip_scale: [1.0; 8],
    });
    Ok(())
}

/// Atomically replace all four commands after validating every operand.
pub fn set_wheel_commands(
    world: &mut World,
    body: Entity,
    commands: WheelCommands,
) -> Result<(), ChassisError> {
    let state = world
        .get::<RollingWheels>(body)
        .ok_or(ChassisError::Invalid("wheels not enabled"))?;
    commands.validate(&state.config)?;
    if world
        .get::<ChassisTelemetry>(body)
        .is_none_or(|t| t.failure.is_some())
    {
        return Err(ChassisError::Invalid("failed chassis"));
    }
    world
        .get_mut::<RollingWheels>(body)
        .ok_or(ChassisError::Invalid("wheels not enabled"))?
        .commands = commands;
    Ok(())
}

/// Actual declared source, not inferred from a collider's colour or name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoadGripSource {
    /// Baked material of the exact triangle selected by verified city collision.
    Map {
        /// Static tile body hit by the tire.
        body: Entity,
        /// Baked material from the source geometry.
        tile_material: oren_mapgen::material::MapMaterial,
        /// Live weather and catalog revisions for this contact.
        material: SurfaceMaterialStamp,
    },
    /// Explicit custom/test static road.
    Explicit {
        /// Actual owning static rigid body.
        body: Entity,
    },
    /// Arena support with the revision at which these coefficients were assigned.
    Arena {
        /// Actual owning static rigid body.
        body: Entity,
        /// Authoritative collider identity/revision when grip was assigned.
        key: SurfaceKey,
    },
    /// Real server catalog bound to an actual ArenaBody, with material/weather provenance.
    Catalog {
        /// Actual owning static rigid body.
        body: Entity,
        /// Current authoritative geometry identity/revision.
        key: SurfaceKey,
        /// Exact definitions and wetness used for this fixed-step force.
        material: SurfaceMaterialStamp,
    },
}

/// Validated friction on the owning static rigid body. Child colliders inherit
/// only through their actual ColliderOf parent. There is no implicit dry road.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct RoadGrip {
    friction: RoadFriction,
    source: RoadGripSource,
}

impl RoadGrip {
    pub(super) fn longitudinal_coefficient(self) -> f64 {
        self.friction.longitudinal
    }
}

/// Assign explicit coefficients. An ArenaBody records its current surface key;
/// changing that revision invalidates this value until the caller assigns anew.
pub fn set_road_grip(
    world: &mut World,
    body: Entity,
    friction: RoadFriction,
) -> Result<(), ChassisError> {
    if ![friction.longitudinal, friction.lateral]
        .into_iter()
        .all(|v| v.is_finite() && (0.0..=5.0).contains(&v))
        || world.get::<RigidBody>(body) != Some(&RigidBody::Static)
    {
        return Err(ChassisError::Invalid("road friction/static body"));
    }
    let source = if let Some(arena) = world.get::<crate::arena::ArenaBody>(body) {
        if world.contains_resource::<RoadSurfaces>() {
            return Err(ChassisError::Invalid(
                "server arena uses surface catalog, not manual grip",
            ));
        }
        RoadGripSource::Arena {
            body,
            key: arena.key,
        }
    } else if world.get::<VehicleRoad>(body).is_some() {
        RoadGripSource::Explicit { body }
    } else {
        return Err(ChassisError::Invalid("undeclared road"));
    };
    world.entity_mut(body).insert(RoadGrip { friction, source });
    Ok(())
}

/// Per-step native angular/tire evidence; absent on a passive chassis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RollingTelemetry {
    /// Angular state before/after the one native backward-Euler call.
    pub previous_speed_rad_s: f64,
    /// Actual accepted native speed.
    pub angular_speed_rad_s: f64,
    /// Actual accepted bounded angle.
    pub angle_radians: f64,
    /// Current explicit drive/brake/steer commands, same wheel index.
    pub drive_nm: f64,
    /// Nonnegative configured brake capacity.
    pub brake_capacity_nm: f64,
    /// Current steering angle.
    pub steering_radians: f32,
    /// Exact returned signed brake moment.
    pub brake_torque_nm: f64,
    /// Native torque residual and number of bounded iterations.
    pub balance_residual_nm: f64,
    /// Zero for static/free-wheel closed forms.
    pub iterations: u8,
    /// Contact frame and actual point velocities; airborne values are zero.
    pub forward: Vec3,
    /// Orthonormal contact right direction.
    pub right: Vec3,
    /// Sampled point speed along forward.
    pub forward_speed_mps: f64,
    /// Sampled point speed along right.
    pub right_speed_mps: f64,
    /// Exact validated road coefficient provenance, absent without support.
    pub road: Option<RoadGripSource>,
    /// Exact coefficients supplied to the native tire model.
    pub friction: Option<RoadFriction>,
    /// Native returned tire force/slip/reaction.
    pub tire: TireForce,
    /// The corresponding finite world-space traction force.
    pub tire_force: Vec3,
    /// Axle angular momentum correction, added once to the rigid body.
    pub axle_torque: Vec3,
}

pub(super) use advance::{Kinematics, evaluate};

pub(super) fn catalog_grip(
    catalog: &RoadSurfaces,
    body: Entity,
    key: SurfaceKey,
) -> Result<RoadGrip, ChassisError> {
    let (friction, material) = catalog.resolve(key)?;
    Ok(RoadGrip {
        friction,
        source: RoadGripSource::Catalog {
            body,
            key,
            material,
        },
    })
}

pub(super) fn map_grip(
    catalog: &RoadSurfaces,
    body: Entity,
    tile_material: oren_mapgen::material::MapMaterial,
) -> Result<RoadGrip, ChassisError> {
    let profile = crate::map_collision::drive_profile(tile_material)
        .ok_or_else(|| ChassisError::Runtime("unsupported map tire material".into()))?;
    let (friction, material) = catalog.resolve_profile_id(profile)?;
    Ok(RoadGrip {
        friction,
        source: RoadGripSource::Map {
            body,
            tile_material,
            material,
        },
    })
}

pub(super) fn checked_grip(
    grip: &RoadGrip,
    body: Entity,
    arena: Option<SurfaceKey>,
    explicit: bool,
) -> Result<RoadGrip, ChassisError> {
    let expected = match arena {
        Some(key) => RoadGripSource::Arena { body, key },
        None if explicit => RoadGripSource::Explicit { body },
        None => return Err(ChassisError::Runtime("road declaration disappeared".into())),
    };
    if grip.source != expected {
        return Err(ChassisError::Runtime(
            "road grip identity/revision changed".into(),
        ));
    }
    Ok(*grip)
}
