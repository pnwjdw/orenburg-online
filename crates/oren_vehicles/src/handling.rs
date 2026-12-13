use crate::{CatalogError, DriveSelector, invalid};
use serde::{Deserialize, Serialize};

/// Which axle receives drive torque; independent of brake distribution.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DriveLayout {
    /// Front-wheel drive: all drive torque goes to the front axle.
    Fwd,
    /// Rear-wheel drive: all drive torque goes to the rear axle.
    Rwd,
    /// All-wheel drive with an explicit nonzero share at both axles.
    Awd {
        /// Front share strictly between zero and one; the rear gets the remainder.
        front_share: f32,
    },
}

/// Signed aggregate torque per axle, before differentials and tire forces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxleTorque {
    /// Total front-axle torque in newton-metres.
    pub front_nm: f32,
    /// Total rear-axle torque in newton-metres.
    pub rear_nm: f32,
}

impl DriveLayout {
    /// Validate a declared AWD split; zero/one use the explicit two-wheel variants.
    pub fn validate(self) -> Result<(), CatalogError> {
        if let Self::Awd { front_share } = self
            && (!front_share.is_finite() || front_share <= 0.0 || front_share >= 1.0)
        {
            return Err(invalid(
                "доля передней оси полного привода должна быть внутри (0, 1)",
            ));
        }
        Ok(())
    }

    /// Distribute signed drive torque without inventing traction or braking physics.
    pub fn distribute(self, torque_nm: f32) -> Result<AxleTorque, CatalogError> {
        self.validate()?;
        if !torque_nm.is_finite() {
            return Err(invalid("неконечный крутящий момент"));
        }
        let front = match self {
            Self::Fwd => 1.0,
            Self::Rwd => 0.0,
            Self::Awd { front_share } => front_share,
        };
        Ok(AxleTorque {
            front_nm: torque_nm * front,
            rear_nm: torque_nm * (1.0 - front),
        })
    }
}

/// Which wheels steer. The steering axle is independent of the drive layout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteeringAxle {
    /// Front steering is the default for existing road-vehicle definitions.
    #[default]
    Front,
    /// Rear steering, used by counterbalanced forklifts.
    Rear,
}

/// Declared acceptance goals. Runtime measurement and tire/brake simulation are separate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceTargets {
    /// Target maximum road speed in km/h, not an instantaneous velocity override.
    pub top_speed_kmh: f32,
    /// Speed used in standing-start and full-stop measurements, defaulting to 100 km/h.
    #[serde(default = "road_test_speed")]
    pub measurement_speed_kmh: f32,
    /// Standing-start time to reach the measurement speed, in seconds.
    #[serde(alias = "zero_to_hundred_seconds")]
    pub acceleration_seconds: f32,
    /// Dry-asphalt braking distance from the measurement speed, in metres.
    #[serde(alias = "braking_100_to_zero_m")]
    pub braking_distance_m: f32,
}

const fn road_test_speed() -> f32 {
    100.0
}

impl PerformanceTargets {
    fn valid(self) -> bool {
        let distance_scale = (self.measurement_speed_kmh / road_test_speed()).powi(2);
        range(self.measurement_speed_kmh, 5.0, 400.0)
            && range(self.top_speed_kmh, self.measurement_speed_kmh, 450.0)
            && range(self.acceleration_seconds, 0.5, 90.0)
            && range(
                self.braking_distance_m,
                10.0 * distance_scale,
                250.0 * distance_scale,
            )
    }
}

/// How the fitted tire compound changes the surface's traction limits.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TireGrip {
    /// Multiplier for traction and service braking.
    pub longitudinal: f64,
    /// Multiplier for cornering.
    pub lateral: f64,
}

impl Default for TireGrip {
    fn default() -> Self {
        Self {
            longitudinal: 1.0,
            lateral: 1.0,
        }
    }
}

impl TireGrip {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn valid(self) -> bool {
        [self.longitudinal, self.lateral]
            .into_iter()
            .all(|value| (0.5..=1.6).contains(&value))
    }
}

/// Data for later chassis/engine integration; no rigid body is created here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handling {
    /// Unladen vehicle mass in kilograms.
    pub mass_kg: f32,
    /// Chassis-local centre of mass in metres, X right/Y up/forward -Z.
    pub center_of_mass_m: [f32; 3],
    /// Distance between axle centres in metres.
    pub wheelbase_m: f32,
    /// Left-to-right wheel centre spacing per axle, front then rear, in metres.
    pub track_m: [f32; 2],
    /// Unloaded front tire radius in metres, also used at the rear by default.
    pub wheel_radius_m: f32,
    /// Unloaded rear tire radius in metres for unequal tyres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rear_wheel_radius_m: Option<f32>,
    /// Declared engine peak mechanical power in kilowatts.
    pub peak_power_kw: f32,
    /// Authored peak effort in first gear at the driven tires, in newtons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_gear_tractive_force_n: Option<f32>,
    /// Available driven axles and, for AWD, their aggregate torque split.
    pub drive: DriveLayout,
    /// Authoritative selectable transfer positions, when supported by this model.
    #[serde(default, skip_serializing_if = "DriveSelector::is_fixed")]
    pub drive_selector: DriveSelector,
    /// Axle receiving the steering command.
    #[serde(default)]
    pub steering_axle: SteeringAxle,
    /// Number of available forward gear ratios.
    #[serde(default = "default_forward_gears")]
    pub forward_gears: u8,
    /// Brake effort carried by the front axle in normal service braking.
    #[serde(default = "default_front_brake_share")]
    pub front_brake_share: f32,
    /// Maximum stationary road-wheel steering angle in degrees.
    #[serde(default = "default_steering_lock")]
    pub steering_lock_degrees: f32,
    /// Tires fitted to the vehicle before any upgrades. Older data keeps neutral grip.
    #[serde(default, skip_serializing_if = "TireGrip::is_default")]
    pub tire_grip: TireGrip,
    /// Rear tire cornering stiffness relative to the usual front tire.
    #[serde(
        default = "unit_stiffness",
        skip_serializing_if = "unit_cornering_stiffness"
    )]
    pub rear_cornering_stiffness: f64,
    /// Limit service braking to the rolling traction available at each wheel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anti_lock_brakes: bool,
    /// Limit driven wheel torque while available road grip is below the request.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub traction_control: bool,
    /// Correct excess yaw by cutting drive torque and braking a front wheel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stability_control: bool,
    /// Permit a seated driver to toggle the installed default-on yaw controller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stability_control_switchable: bool,
    /// One fixed output ratio with electric launch torque and no gear shifts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single_speed_electric: bool,
    /// Explicit targets to be tested by future physical scenarios.
    pub targets: PerformanceTargets,
}

const fn default_forward_gears() -> u8 {
    5
}

const fn default_front_brake_share() -> f32 {
    0.62
}

const fn default_steering_lock() -> f32 {
    34.0
}

const fn unit_stiffness() -> f64 {
    1.0
}

fn unit_cornering_stiffness(value: &f64) -> bool {
    *value == unit_stiffness()
}

fn range(value: f32, lower: f32, upper: f32) -> bool {
    value.is_finite() && (lower..=upper).contains(&value)
}

impl Handling {
    /// Reject nonfinite or out-of-domain road-vehicle definitions.
    /// These broad authoring bounds do not prove the declared performance is achievable.
    pub fn validate(&self) -> Result<(), CatalogError> {
        self.drive.validate()?;
        self.drive_selector.validate(self.drive)?;
        if self.stability_control_switchable && !self.stability_control {
            return Err(invalid("выключатель ESC требует установленной системы"));
        }
        if !range(self.mass_kg, 300.0, 40_000.0)
            || !self
                .center_of_mass_m
                .iter()
                .all(|value| range(*value, -10.0, 10.0))
            || !range(self.wheelbase_m, 1.0, 8.0)
            || !self.track_m.iter().all(|value| range(*value, 0.7, 4.0))
            || !range(self.wheel_radius_m, 0.15, 0.8)
            || self
                .rear_wheel_radius_m
                .is_some_and(|radius| !range(radius, 0.15, 0.8))
            || !range(self.peak_power_kw, 10.0, 2_000.0)
            || self
                .first_gear_tractive_force_n
                .is_some_and(|force| !range(force, 100.0, 300_000.0))
            || !(1..=12).contains(&self.forward_gears)
            || (self.single_speed_electric && self.forward_gears != 1)
            || !range(self.front_brake_share, 0.0, 1.0)
            || !range(self.steering_lock_degrees, 1.0, 65.0)
            || !self.tire_grip.valid()
            || !(0.6..=2.0).contains(&self.rear_cornering_stiffness)
            || !self.targets.valid()
        {
            return Err(invalid(
                "масса, геометрия, мощность или целевые характеристики вне диапазона",
            ));
        }
        Ok(())
    }
}
