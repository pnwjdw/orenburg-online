//! Engine and transmission for an explicitly controlled chassis.

use super::*;
use oren_shared::{MAX_VEHICLE_ENGINE_RPM, Validate, VehicleInput};
use oren_vehicles::{
    DriveLayout, DriveMode, DriveSelector, Handling,
    physics::{
        FixedStep,
        traction::{self, Transmission},
    },
};

const IDLE_RPM: f32 = 800.0;
const REDLINE_RPM: f32 = MAX_VEHICLE_ENGINE_RPM as f32;
const SHIFT_SECONDS: f32 = 0.16;
const DIRECTION_CHANGE_MPS: f32 = 0.65;
const PEDAL_DIRECTION_STOP_MPS: f32 = 0.15;
const STEERING_RATE_RADIANS_PER_SECOND: f32 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gear {
    Reverse,
    Forward(u8),
}

/// Suspension forces drive the mechanical regulator. Per-wheel grip and
/// damage set a separate torque limit for ABS, traction and yaw control.
#[derive(Clone, Copy)]
pub(super) struct TireLoads {
    pub(super) contact_torques: [Option<f64>; 8],
    pub(super) normal_load_n: [f64; 8],
}

/// Persistent engine, automatic ratio and driver command for a driven chassis.
#[derive(Component, Clone, Debug)]
pub struct Powertrain {
    handling: Handling,
    transmission: Transmission,
    gear: Gear,
    drive_mode: Option<DriveMode>,
    engine_running: bool,
    input: VehicleInput,
    rpm: f32,
    accepted_load: u8,
    steering_radians: f32,
    front_middle_steering_ratio: f32,
    shift_remaining: f32,
    upshifting: bool,
    /// Engine power share left by damage (1 = healthy).
    pub(crate) damage_power: f32,
    /// The engine is too damaged to run.
    pub(crate) damage_dead: bool,
    /// Steering pull from bent suspension, radians.
    pub(crate) damage_pull: f32,
}

impl Powertrain {
    pub(super) fn parking(&self) -> bool {
        self.input.handbrake && self.input.throttle == 0.0 && self.input.brake == 0.0
    }

    /// Engine speed measured from the driven tires through the current gear.
    pub fn engine_rpm(&self) -> f32 {
        self.rpm
    }

    pub(crate) fn engine_sample(&self) -> Option<(u16, u8)> {
        let rpm = self.rpm.round() as u16;
        (self.engine_running && (1..=MAX_VEHICLE_ENGINE_RPM).contains(&rpm))
            .then_some((rpm, self.accepted_load))
    }

    /// Forward gear number, or -1 for reverse.
    pub fn gear(&self) -> i8 {
        match self.gear {
            Gear::Reverse => -1,
            Gear::Forward(index) => index as i8,
        }
    }

    /// Whether this instance currently executes the factory yaw controller.
    pub fn esc_enabled(&self) -> bool {
        self.handling.stability_control
    }

    /// Current driver-selected transfer-case position, if fitted.
    pub fn drive_mode(&self) -> Option<DriveMode> {
        self.drive_mode
    }

    /// Effective layout and transfer reduction used by the next tire-force step.
    pub fn drive_settings(&self) -> (DriveLayout, f32) {
        self.drive_mode
            .and_then(|mode| {
                self.handling
                    .drive_selector
                    .setting(self.handling.drive, mode)
            })
            .unwrap_or((self.handling.drive, 1.0))
    }

    pub(crate) fn toggle_esc(&mut self) -> Result<bool, &'static str> {
        if !self.handling.stability_control_switchable {
            return Err("У этой модели нет выключателя ESC");
        }
        self.handling.stability_control = !self.handling.stability_control;
        Ok(self.handling.stability_control)
    }

    pub(crate) fn select_drive(
        &mut self,
        mode: DriveMode,
        speed_mps: f32,
    ) -> Result<(), &'static str> {
        let selector = self.handling.drive_selector;
        if selector.setting(self.handling.drive, mode).is_none() {
            return Err(match selector {
                DriveSelector::Fixed => "У этой модели привод без переключателя",
                DriveSelector::PartTimeAwd { .. } => "Для этой модели доступны 2H и 4H",
                DriveSelector::LowRange { .. } => "Для этой модели доступны 4H и 4L",
            });
        }
        if self.drive_mode == Some(mode) {
            return Ok(());
        }
        if !speed_mps.is_finite() || speed_mps.abs() > DIRECTION_CHANGE_MPS {
            return Err("Остановите машину перед переключением раздаточной коробки");
        }
        self.drive_mode = Some(mode);
        if matches!(self.gear, Gear::Forward(_)) {
            self.gear = Gear::Forward(1);
        }
        self.shift_remaining = SHIFT_SECONDS;
        self.upshifting = false;
        Ok(())
    }

    pub(super) fn evaluate(
        mut self,
        wheels: &RollingWheels,
        rotation: Quat,
        velocity: Vec3,
        angular: Vec3,
        step: FixedStep,
        loads: TireLoads,
    ) -> Result<(Self, WheelCommands, Vec3), ChassisError> {
        let contact_torques = loads.contact_torques;
        let dt = step.seconds() as f32;
        let forward = rotation * Vec3::NEG_Z;
        let speed = forward.dot(velocity);
        let top = self.handling.targets.top_speed_kmh / 3.6;
        let (layout, reduction) = self.drive_settings();
        let geared_top = top / reduction;
        let reverse_speed = (top * 0.3).min(11.0) / reduction;
        let front_radius = self.handling.wheel_radius_m;
        let rear_radius = self.handling.rear_wheel_radius_m.unwrap_or(front_radius);
        let shares = layout
            .distribute(1.0)
            .map_err(|error| ChassisError::Runtime(error.to_string()))?;
        let wheel_angular = wheels.angular_speeds_rad_s();
        let front_middle = wheels.front_middle_radii();
        let (front_speed, effective_front_radius) = axle_speed(
            [wheel_angular[0], wheel_angular[1]],
            front_radius,
            front_middle.map(|radii| (radii, [wheels.motion_at(6).1, wheels.motion_at(7).1])),
        );
        let middle = wheels.middle_radii();
        let (rear_speed, effective_rear_radius) = axle_speed(
            [wheel_angular[2], wheel_angular[3]],
            rear_radius,
            middle.map(|radii| (radii, [wheels.motion_at(4).1, wheels.motion_at(5).1])),
        );
        let wheel_speed = (front_speed * shares.front_nm + rear_speed * shares.rear_nm).abs();
        let wants_forward = self.input.throttle > 0.0;
        let both_pedals = wants_forward && self.input.brake > 0.0;
        let wants_reverse = !wants_forward && self.input.brake > 0.0;
        let reverse_selected = self.gear == Gear::Reverse;
        let changing_direction =
            (wants_reverse && !reverse_selected) || (wants_forward && reverse_selected);
        let lateral_speed = (rotation * Vec3::X).dot(velocity);
        let lateral_drift = if changing_direction {
            lateral_speed
        } else {
            0.0
        };
        let opposing_speed = if wants_reverse { speed } else { -speed };
        // Finish braking before shifting under an opposite pedal. Keep the
        // existing W+S burnout and engine-off response.
        let moving_against_pedal = if both_pedals || !self.engine_running {
            (wants_reverse && speed > DIRECTION_CHANGE_MPS)
                || (wants_forward && speed < -DIRECTION_CHANGE_MPS)
        } else {
            (wants_forward || wants_reverse)
                && opposing_speed.max(0.0).hypot(lateral_drift) > PEDAL_DIRECTION_STOP_MPS
        };
        if !moving_against_pedal {
            if wants_reverse && self.engine_running {
                self.gear = Gear::Reverse;
            } else if self.input.throttle > 0.0 && self.gear == Gear::Reverse {
                self.gear = Gear::Forward(1);
            }
        }
        self.transmission
            .refresh(&self.handling)
            .map_err(|error| ChassisError::Runtime(error.to_string()))?;
        self.shift_remaining = (self.shift_remaining - dt).max(0.0);
        if self.shift_remaining == 0.0 || changing_direction {
            self.upshifting = false;
        }
        if self.engine_running
            && self.shift_remaining == 0.0
            && let Gear::Forward(index) = self.gear
        {
            let gears = self.handling.forward_gears;
            let road_fraction = speed.abs() / geared_top;
            let engine_fraction = road_fraction * self.transmission.ratio(index);
            let changed = if engine_fraction > traction::UPSHIFT && index < gears {
                index + 1
            } else if index > 1 && road_fraction * self.transmission.ratio(index - 1) < 0.75 {
                // A downshift is safe when the receiving gear stays below
                // its upshift band. This also works with wide two-speed boxes.
                index - 1
            } else {
                index
            };
            if changed != index {
                self.gear = Gear::Forward(changed);
                self.shift_remaining = self.transmission.shift_seconds();
                self.upshifting = changed > index && wants_forward && !both_pedals;
            }
        }
        let (normal_speed, ratio, sign) = match self.gear {
            Gear::Forward(index) => (geared_top, self.transmission.ratio(index), 1.0),
            Gear::Reverse => (reverse_speed, 1.0, -1.0),
        };
        let fraction = wheel_speed * ratio / normal_speed;
        let requested_rpm = if self.engine_running {
            (fraction * REDLINE_RPM).clamp(IDLE_RPM, REDLINE_RPM)
        } else {
            0.0
        };
        self.rpm += (requested_rpm - self.rpm) * (dt * 12.0).min(1.0);

        if self.damage_dead {
            self.engine_running = false;
        }
        let mass = self.handling.mass_kg;
        let target_speed = self.handling.targets.measurement_speed_kmh / 3.6;
        let throttle = if !self.engine_running || moving_against_pedal {
            0.0
        } else if self.shift_remaining > 0.0 {
            if self.upshifting && wants_forward && !both_pedals && !self.input.handbrake {
                self.input.throttle * self.transmission.upshift_share()
            } else {
                0.0
            }
        } else if wants_reverse {
            self.input.brake
        } else {
            self.input.throttle
        };
        let available_force = self.transmission.available_force(
            self.gear(),
            reduction,
            wheel_speed.max(speed.abs()),
            self.damage_power,
        );
        let drive_force = sign * throttle * traction::torque_curve(fraction) * available_force;
        let effective_radius = 1.0
            / (shares.front_nm / effective_front_radius + shares.rear_nm / effective_rear_radius);
        let brake_pedal = if moving_against_pedal {
            self.input.brake.max(self.input.throttle)
        } else if wants_reverse && self.engine_running {
            0.0
        } else {
            self.input.brake
        };
        let rated_force =
            1.06 * mass * target_speed.powi(2) / (2.0 * self.handling.targets.braking_distance_m);
        let service = if both_pedals || self.input.handbrake {
            0.0
        } else {
            brake_pedal
        };
        let mut brake_force = rated_force;
        let front_share = if both_pedals && speed.abs() < DIRECTION_CHANGE_MPS {
            match layout {
                DriveLayout::Fwd => 0.0,
                DriveLayout::Rwd => 1.0,
                DriveLayout::Awd { .. } => self.handling.front_brake_share,
            }
        } else if service > 0.0 {
            let rotating = wheels.equivalent_wheel_masses();
            brake_force = self.service_brake_force(rated_force, target_speed, rotating);
            // T/r = F_road + (I/r²) * a. The fraction needed to slow the
            // rotors stays on their own axles while pitch transfers road
            // load. Use equivalent weights only in the hydraulic linkage,
            // never as suspension loads or tire grip.
            let effective = std::array::from_fn(|i| {
                let normal = loads.normal_load_n[i];
                if normal > 0.0 {
                    normal + 9.81 * rotating[i]
                } else {
                    normal
                }
            });
            oren_vehicles::physics::brakes::service_front_fraction(
                self.handling.front_brake_share,
                service,
                effective,
            )
            .map_err(|error| ChassisError::Runtime(error.to_string()))?
        } else {
            self.handling.front_brake_share
        };
        let front_brake = f64::from(0.5 * brake_pedal * brake_force * front_share * front_radius);
        let park = if self.input.handbrake {
            mass * 4.5 * rear_radius
        } else {
            0.0
        };
        let rear_brake =
            f64::from(0.5 * (brake_pedal * brake_force * (1.0 - front_share) * rear_radius + park));

        let steering_limit =
            self.handling.steering_lock_degrees.to_radians() / (1.0 + (speed / 18.0).powi(2));
        let desired = self.input.steering * steering_limit;
        let max_change = dt * STEERING_RATE_RADIANS_PER_SECOND;
        self.steering_radians += (desired - self.steering_radians).clamp(-max_change, max_change);
        let coasting = self.engine_running && self.input.throttle == 0.0 && self.input.brake == 0.0;
        let correction = if self.handling.stability_control
            && speed > 10.0
            && (throttle > 0.0 || coasting)
            && !both_pedals
            && !self.input.handbrake
        {
            let yaw = (rotation * Vec3::Y).dot(angular);
            let desired_yaw = -speed * self.steering_radians.tan() / self.handling.wheelbase_m;
            desired_yaw - yaw - 2.1 * lateral_speed.atan2(speed)
        } else {
            0.0
        };
        let intervention = ((correction.abs() - 0.028) / 0.28).clamp(0.0, 1.0);
        let mut commands = WheelCommands::from_axles(
            layout,
            self.handling.steering_axle,
            drive_force * effective_radius * (1.0 - 0.75 * intervention),
            self.steering_radians + self.damage_pull,
            [front_brake, front_brake, rear_brake, rear_brake],
        )?;
        let [fl, fr, rl, rr, ml, mr, fml, fmr] = loads.normal_load_n;
        if let Some(radii) = middle {
            commands.drive_nm[2] *= 0.5;
            commands.drive_nm[3] *= 0.5;
            commands.middle_drive_nm = [commands.drive_nm[2], commands.drive_nm[3]];
            let outer =
                oren_vehicles::physics::brakes::tandem_outer_fraction(service, [rl, rr], [ml, mr])
                    .map_err(|error| ChassisError::Runtime(error.to_string()))?;
            commands.brake_capacity_nm[2] *= outer;
            commands.brake_capacity_nm[3] *= outer;
            commands.middle_brake_capacity_nm =
                radii.map(|radius| rear_brake * (1.0 - outer) * radius / f64::from(rear_radius));
        }
        if let Some(radii) = front_middle {
            commands.drive_nm[0] *= 0.5;
            commands.drive_nm[1] *= 0.5;
            commands.front_middle_drive_nm = [commands.drive_nm[0], commands.drive_nm[1]];
            let outer = oren_vehicles::physics::brakes::tandem_outer_fraction(
                service,
                [fl, fr],
                [fml, fmr],
            )
            .map_err(|error| ChassisError::Runtime(error.to_string()))?;
            commands.brake_capacity_nm[0] *= outer;
            commands.brake_capacity_nm[1] *= outer;
            commands.front_middle_brake_capacity_nm =
                radii.map(|radius| front_brake * (1.0 - outer) * radius / f64::from(front_radius));
            let steer =
                (commands.steering_radians[0].tan() * self.front_middle_steering_ratio).atan();
            commands.front_middle_steering_radians = [steer; 2];
        }
        if self.handling.anti_lock_brakes
            && brake_pedal > 0.0
            && !both_pedals
            && !self.input.handbrake
            && speed.abs() > DIRECTION_CHANGE_MPS
        {
            let [ml, mr] = middle.unwrap_or([f64::from(rear_radius); 2]);
            let [mfl, mfr] = front_middle.unwrap_or([f64::from(front_radius); 2]);
            let front = f64::from(front_radius);
            let rear = f64::from(rear_radius);
            limit_service_braking(
                &mut commands,
                [front, front, rear, rear, ml, mr, mfl, mfr],
                contact_torques,
                wheels,
                f64::from(speed),
                f64::from(mass),
            );
        }
        if intervention > 0.0 {
            // Braking the right front tire produces a negative yaw moment.
            let wheel = usize::from(correction < 0.0);
            if let Some(limit) = contact_torques[wheel] {
                commands.brake_capacity_nm[wheel] =
                    commands.brake_capacity_nm[wheel].max(0.68 * f64::from(intervention) * limit);
            }
        }
        // The slipping clutch meters launch torque. A car with traction
        // control also uses the available grip once the clutch is engaged.
        if (speed.abs() < 12.0 || self.handling.traction_control)
            && !both_pedals
            && !self.input.handbrake
        {
            let mut clutch = self.transmission.clutch_share();
            if self.handling.traction_control || self.gear == Gear::Reverse {
                clutch = clutch.min(0.99);
            }
            for (torque, limit) in commands
                .drive_nm
                .iter_mut()
                .chain(commands.middle_drive_nm.iter_mut())
                .chain(commands.front_middle_drive_nm.iter_mut())
                .zip(contact_torques)
            {
                if let Some(limit) = limit {
                    *torque = torque.signum() * torque.abs().min(limit * clutch);
                } else if self.handling.traction_control {
                    *torque = 0.0;
                }
            }
        }
        // Stored on the candidate powertrain, which is committed only after
        // the fixed step accepts all wheel forces. Coasting and interrupted
        // torque are silent on this load axis even if the RPM remains high.
        let available_torque = f64::from(available_force) * f64::from(effective_radius);
        let accepted_torque: f64 = commands
            .drive_nm
            .iter()
            .chain(&commands.middle_drive_nm)
            .chain(&commands.front_middle_drive_nm)
            .map(|torque| torque.abs())
            .sum();
        self.accepted_load = if available_torque.is_finite() && available_torque > 0.0 {
            (255.0 * (accepted_torque / available_torque).clamp(0.0, 1.0)).round() as u8
        } else {
            0
        };
        let supported = contact_torques.iter().any(Option::is_some);
        let drag = -forward * self.transmission.resistance(speed, supported);
        if !drag.is_finite() {
            return Err(ChassisError::Runtime("nonfinite road resistance".into()));
        }
        Ok((self, commands, drag))
    }

    fn service_brake_force(&self, rated: f32, speed: f32, rotating: [f64; 8]) -> f32 {
        // Use the same 0.60 g design load as the stock hydraulic balance.
        // Light-duty systems do not need the full emergency pressure reserve.
        // Blend it in over the upper half of the design range.
        const DESIGN: f32 = 0.60 * 9.81;
        let deceleration = speed.powi(2) / (2.0 * self.handling.targets.braking_distance_m);
        if deceleration >= DESIGN {
            return rated;
        }
        // For constant nominal deceleration v² is linear in distance.
        // Evaluate rolling and quadratic drag at the midpoint in distance,
        // accounting for their work once. This sizes the hardware, leaving
        // actual signed drag and per-wheel friction to their own solvers.
        let resistance = self
            .transmission
            .resistance(speed * std::f32::consts::FRAC_1_SQRT_2, true);
        let effective_mass = self.handling.mass_kg + rotating.iter().sum::<f64>() as f32;
        // Even a very bluff, lightly loaded body must keep braking at low
        // speed. Only credit road losses up to the hydraulic reserve.
        let reserve = rated - self.handling.mass_kg * deceleration;
        let work_force = (effective_mass * deceleration - resistance.min(reserve)).min(rated);
        let assist = (2.0 * deceleration / DESIGN - 1.0).max(0.0);
        work_force + assist * (rated - work_force)
    }
}

fn limit_service_braking(
    commands: &mut WheelCommands,
    radii: [f64; 8],
    contact_torques: [Option<f64>; 8],
    wheels: &RollingWheels,
    speed: f64,
    mass: f64,
) {
    let requested = std::array::from_fn::<_, 8, _>(|index| commands.wheel(index).1 / radii[index]);
    let grip = std::array::from_fn::<_, 8, _>(|index| {
        0.995 * contact_torques[index].unwrap_or_default() / radii[index]
    });
    // At rolling speed brake torque decelerates both the body and the rotor:
    // T/r = F_road + (I/r²) * a. The latter is internal to the wheel solve,
    // never extra road friction. Release it progressively on incipient lock.
    let rotating = wheels.equivalent_wheel_masses();
    let deceleration = requested.iter().sum::<f64>().min(grip.iter().sum()) / mass;
    let available = std::array::from_fn::<_, 8, _>(|index| {
        let rim = wheels.motion_at(index).1 * radii[index];
        let rolling = (rim / speed).clamp(0.0, 1.0);
        let release = ((rolling - 0.80) / 0.10).clamp(0.0, 1.0);
        let inertia = rotating[index] * deceleration * rolling * release;
        grip[index] + inertia.min(0.08 * grip[index])
    });
    let used = std::array::from_fn::<_, 8, _>(|index| requested[index].min(available[index]));
    let used_total = used.iter().sum::<f64>();
    let unused = requested.iter().sum::<f64>() - used_total;
    let reserve = available.iter().sum::<f64>() - used_total;
    let redistribution = if reserve > 0.0 {
        (unused / reserve).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let brake_torques = commands
        .brake_capacity_nm
        .iter_mut()
        .chain(commands.middle_brake_capacity_nm.iter_mut())
        .chain(commands.front_middle_brake_capacity_nm.iter_mut());
    for (index, torque) in brake_torques.enumerate() {
        *torque = (used[index] + redistribution * (available[index] - used[index])) * radii[index];
    }
}

fn axle_speed(angular: [f64; 2], radius: f32, extra: Option<([f64; 2], [f64; 2])>) -> (f32, f32) {
    let base_speed = (angular[0] as f32 + angular[1] as f32) * radius;
    let Some(([left, right], [left_omega, right_omega])) = extra else {
        return (base_speed * 0.5, radius);
    };
    let surface = base_speed + left_omega as f32 * left as f32 + right_omega as f32 * right as f32;
    (
        surface * 0.25,
        (2.0 * radius + left as f32 + right as f32) * 0.25,
    )
}

/// Attach engine controls to an existing chassis with compatible wheels.
pub fn enable_powertrain(
    world: &mut World,
    body: Entity,
    handling: &Handling,
) -> Result<(), ChassisError> {
    handling
        .validate()
        .map_err(|_| ChassisError::Invalid("handling data"))?;
    let chassis = world
        .get::<PassiveChassis>(body)
        .ok_or(ChassisError::Invalid("not a chassis"))?;
    let wheels = world
        .get::<RollingWheels>(body)
        .ok_or(ChassisError::Invalid("wheels not enabled"))?;
    if world.get::<Powertrain>(body).is_some()
        || chassis.0.mass_kg != handling.mass_kg
        || chassis.0.wheel_radius(0) != handling.wheel_radius_m
        || chassis.0.wheel_radius(2)
            != handling
                .rear_wheel_radius_m
                .unwrap_or(handling.wheel_radius_m)
        || handling.steering_lock_degrees.to_radians() > wheels.steering_limit_radians()
    {
        return Err(ChassisError::Invalid("powertrain and chassis geometry"));
    }
    let axle_z = |[left, right]: [[f32; 3]; 2]| (left[2] + right[2]) * 0.5;
    let front_middle_steering_ratio = chassis
        .0
        .front_middle_axle
        .zip(chassis.0.middle_axle)
        .map_or(0.0, |(second, third)| {
            let [fl, fr, rl, rr] = chassis.0.mounts_m;
            let rear_group = (axle_z([rl, rr]) + axle_z(third.mounts_m)) * 0.5;
            ((rear_group - axle_z(second.mounts_m)) / (rear_group - axle_z([fl, fr])))
                .clamp(0.0, 1.0)
        });
    let [width, height, _] = chassis.0.collider_size_m;
    let roof = chassis.0.collider_center_m[1] + height * 0.5;
    let transmission = Transmission::new(handling, width * roof)
        .map_err(|_| ChassisError::Invalid("transmission geometry"))?;
    world.entity_mut(body).insert(Powertrain {
        handling: handling.clone(),
        transmission,
        gear: Gear::Forward(1),
        drive_mode: handling.drive_selector.default_mode(),
        engine_running: false,
        input: VehicleInput::default(),
        rpm: 0.0,
        accepted_load: 0,
        steering_radians: 0.0,
        front_middle_steering_ratio,
        shift_remaining: 0.0,
        upshifting: false,
        damage_power: 1.0,
        damage_dead: false,
        damage_pull: 0.0,
    });
    Ok(())
}

/// Update the driver command and engine state before the next fixed step.
pub fn set_powertrain_controls(
    world: &mut World,
    body: Entity,
    engine_running: bool,
    input: VehicleInput,
) -> Result<(), ChassisError> {
    input
        .validate()
        .map_err(|_| ChassisError::Invalid("vehicle input"))?;
    let mut engine = world
        .get_mut::<Powertrain>(body)
        .ok_or(ChassisError::Invalid("powertrain not enabled"))?;
    engine.engine_running = engine_running && !engine.damage_dead;
    engine.input = input;
    Ok(())
}
