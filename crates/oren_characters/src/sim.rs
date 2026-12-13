//! Validated capsule and locomotion definitions in physical SI units.

use avian3d::prelude::Collider;
use bevy_app::{App, Plugin};
use bevy_ecs::prelude::Resource;
use serde::{Deserialize, Serialize};

mod motor;
pub use motor::{
    CharacterMotor, CharacterMotorStep, LowLedgeContact, MAX_MOTION_CHANGES_PER_STEP,
    MidRouteContact, MotorInput, MotorState, TraversalBarrier,
};

/// A character definition failed before installation or collider construction.
#[derive(Debug, thiserror::Error)]
pub enum DefinitionError {
    /// Syntax, missing field or unsupported RON structure.
    #[error("Формат персонажа: {0}")]
    Format(String),
    /// A value or relationship is outside supported physical limits.
    #[error("Некорректный параметр персонажа: {0}")]
    Invalid(&'static str),
}

/// Versioned movement/capsule parameters, independent of any player's saved state.
#[derive(Clone, Debug, PartialEq, Resource, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CharacterDefinition {
    /// Definition schema.
    pub version: u16,
    /// Total standing capsule height, including both hemispheres, in meters.
    pub height: f32,
    /// Total crouched height, including hemispheres.
    pub crouch_height: f32,
    /// Shared horizontal capsule radius in meters.
    pub radius: f32,
    /// Character mass for contact with movable bodies, in kilograms.
    pub mass: f32,
    /// Walking speed in meters per second.
    pub walk_speed: f32,
    /// Running speed in meters per second.
    pub run_speed: f32,
    /// Sprinting speed in meters per second.
    pub sprint_speed: f32,
    /// Crouched speed in meters per second.
    pub crouch_speed: f32,
    /// Maximum non-walking backpedal speed relative to ordinary running.
    #[serde(default = "default_backward_speed_factor")]
    pub backward_speed_factor: f32,
    /// Maximum lateral running speed relative to ordinary running.
    #[serde(default = "default_lateral_speed_factor")]
    pub lateral_speed_factor: f32,
    /// Time to accelerate from rest to running speed.
    pub acceleration_seconds: f32,
    /// Time to stop from running speed on a normal dry surface.
    pub stopping_seconds: f32,
    /// Jump rise above launch position, in meters.
    pub jump_height: f32,
    /// Highest automatic step without a jump.
    pub step_height: f32,
    /// Maximum walkable slope, in degrees from horizontal.
    pub max_slope_degrees: f32,
    /// Fraction of ground acceleration available in the air.
    pub air_control: f32,
    /// Downward acceleration in meters per second squared; positive magnitude.
    pub gravity: f32,
    /// Minimum collision clearance in meters.
    pub skin_width: f32,
    /// Continuous sprint duration from full stamina.
    pub sprint_seconds: f32,
    /// Time to refill empty stamina without sprinting.
    pub stamina_recovery_seconds: f32,
    /// Fall height at which health damage starts.
    pub damage_fall_height: f32,
    /// Fall height lethal to a healthy unarmoured character.
    pub lethal_fall_height: f32,
}

fn default_backward_speed_factor() -> f32 {
    0.55
}

fn default_lateral_speed_factor() -> f32 {
    0.85
}

impl CharacterDefinition {
    /// Parse the complete versioned definition before mutating a live simulation.
    pub fn from_ron(text: &str) -> Result<Self, DefinitionError> {
        let definition: Self =
            ron::from_str(text).map_err(|error| DefinitionError::Format(error.to_string()))?;
        definition.validate()?;
        Ok(definition)
    }
    /// Load the same editable definition compiled into the game as a local fallback.
    pub fn bundled() -> Result<Self, DefinitionError> {
        Self::from_ron(include_str!("../../../data/character.ron"))
    }
    /// Reject unsupported schemas, NaNs, impossible capsules and inconsistent speeds.
    pub fn validate(&self) -> Result<(), DefinitionError> {
        if self.version != 1 {
            return Err(DefinitionError::Invalid("version"));
        }
        for (name, value, min, max) in [
            ("height", self.height, 1.0, 2.5),
            ("crouch_height", self.crouch_height, 0.7, 2.0),
            ("radius", self.radius, 0.1, 0.8),
            ("mass", self.mass, 30.0, 200.0),
            ("walk_speed", self.walk_speed, 0.1, 5.0),
            ("run_speed", self.run_speed, 0.5, 15.0),
            ("sprint_speed", self.sprint_speed, 1.0, 20.0),
            ("crouch_speed", self.crouch_speed, 0.1, 5.0),
            (
                "backward_speed_factor",
                self.backward_speed_factor,
                0.25,
                1.0,
            ),
            ("lateral_speed_factor", self.lateral_speed_factor, 0.25, 1.0),
            ("acceleration_seconds", self.acceleration_seconds, 0.05, 2.0),
            ("stopping_seconds", self.stopping_seconds, 0.05, 2.0),
            ("jump_height", self.jump_height, 0.1, 2.0),
            ("step_height", self.step_height, 0.05, 1.0),
            ("max_slope_degrees", self.max_slope_degrees, 15.0, 60.0),
            ("air_control", self.air_control, 0.0, 1.0),
            ("gravity", self.gravity, 1.0, 30.0),
            ("skin_width", self.skin_width, 0.005, 0.05),
            ("sprint_seconds", self.sprint_seconds, 1.0, 120.0),
            (
                "stamina_recovery_seconds",
                self.stamina_recovery_seconds,
                1.0,
                120.0,
            ),
            ("damage_fall_height", self.damage_fall_height, 1.0, 10.0),
            ("lethal_fall_height", self.lethal_fall_height, 2.0, 30.0),
        ] {
            if !value.is_finite() || !(min..=max).contains(&value) {
                return Err(DefinitionError::Invalid(name));
            }
        }
        if self.crouch_height >= self.height
            || self.crouch_height <= 2.0 * (self.radius + self.skin_width)
            || self.step_height >= self.crouch_height - self.radius
            || self.walk_speed > self.run_speed
            || self.run_speed > self.sprint_speed
            || self.crouch_speed > self.run_speed
            || self.damage_fall_height >= self.lethal_fall_height
        {
            return Err(DefinitionError::Invalid("relationships"));
        }
        Ok(())
    }
    /// Construct a true capsule; Avian's length excludes the two hemispheres.
    pub fn capsule(&self, crouched: bool) -> Result<Collider, DefinitionError> {
        self.validate()?;
        let height = if crouched {
            self.crouch_height
        } else {
            self.height
        };
        Ok(Collider::capsule(self.radius, height - 2.0 * self.radius))
    }
}

/// Install a validated character definition in an authoritative ECS world.
#[derive(Clone)]
pub struct CharacterPlugin(CharacterDefinition);
impl CharacterPlugin {
    /// Validate before any resource is replaced.
    pub fn new(definition: CharacterDefinition) -> Result<Self, DefinitionError> {
        definition.validate()?;
        Ok(Self(definition))
    }
}
impl Plugin for CharacterPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.0.clone());
        motor::install(app);
    }
}
