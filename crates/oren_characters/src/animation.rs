//! Data-driven motion roles, phase origins and measured playback speeds.

use bevy_ecs::prelude::Resource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::{io::Read, path::Path};

pub mod air;
pub mod contact;
pub mod library;
pub mod locomotion;
pub mod supplied_motion;
pub mod terrain;
pub use contact::ContactWindow;
use locomotion::Gait;

/// Independently masked sections of the shared humanoid skeleton.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// Root, pelvis and both legs.
    Legs,
    /// Spine between pelvis and neck.
    Torso,
    /// Clavicles, arms, hands and fingers.
    Arms,
    /// Neck and head.
    Head,
}
impl Layer {
    /// Stable mask group order, shared by every character instance.
    pub const ALL: [Self; 4] = [Self::Legs, Self::Torso, Self::Arms, Self::Head];
    /// Bit used to identify targets belonging to this layer.
    pub fn bit(self) -> u64 {
        1 << self as u8
    }
}
/// Descendants inherit the deepest matching layer root.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LayerDefinition {
    /// Independent section of the body.
    pub layer: Layer,
    /// Exact authored bone names that begin this section.
    pub roots: Vec<String>,
}
/// An authored gait transformed to one of eight movement anchors.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionalBinding {
    /// Speed/posture family.
    pub gait: Gait,
    /// Counterclockwise sector, forward zero and left two.
    pub sector: u8,
    /// Existing verified authored source.
    pub role: Role,
    /// Movement heading, distinct from the source body's heading.
    pub source_motion_yaw_radians: f32,
    /// Evaluate the authored cycle backwards before rotating its movement.
    pub reverse: bool,
    /// Left support onset measured in the reversed authored cycle.
    pub reverse_phase_offset: f32,
}

/// Semantic motion identity independent of a publisher's clip name.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// Quiet standing with authored micro movement.
    Idle,
    /// Forward walking.
    Walk,
    /// Forward running.
    Run,
    /// Forward sprinting.
    Sprint,
    /// Quiet crouching.
    CrouchIdle,
    /// Crouched movement.
    CrouchWalk,
    /// Authored backward movement.
    Backward,
    /// Leftward authored motion anchor.
    StrafeLeft,
    /// Rightward authored motion anchor.
    StrafeRight,
    /// Jump takeoff.
    JumpStart,
    /// Airborne pose loop.
    JumpLoop,
    /// Landing recovery.
    JumpLand,
    /// Authored roll for heavy landing composition.
    Roll,
}
impl Role {
    /// Complete required role set for this schema version.
    pub const ALL: [Self; 13] = [
        Self::Idle,
        Self::Walk,
        Self::Run,
        Self::Sprint,
        Self::CrouchIdle,
        Self::CrouchWalk,
        Self::Backward,
        Self::StrafeLeft,
        Self::StrafeRight,
        Self::JumpStart,
        Self::JumpLoop,
        Self::JumpLand,
        Self::Roll,
    ];
    /// Whether real horizontal speed controls this role's cycle rate.
    pub fn moving(self) -> bool {
        matches!(
            self,
            Self::Walk
                | Self::Run
                | Self::Sprint
                | Self::CrouchWalk
                | Self::Backward
                | Self::StrafeLeft
                | Self::StrafeRight
        )
    }
}
/// One verified authored clip and its locomotion calibration.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// Stable role selected by presentation state.
    pub role: Role,
    /// Exact unique name in the prepared motion library.
    pub clip: String,
    /// Whether the clip repeats rather than completing once.
    pub looped: bool,
    /// Measured stride speed at playback rate one; zero for timed gestures.
    pub natural_speed_mps: f32,
    /// Authored normalized left-contact origin used for phase synchronization.
    pub phase_offset: f32,
    /// Authored root heading relative to the gameplay forward vector.
    pub source_yaw_radians: f32,
    /// Measured left/right stance windows in original authored phase; absent for timed poses.
    pub contacts: Option<[ContactWindow; 2]>,
}
impl Binding {
    /// Playback rate for a physical speed; timed actions retain authored timing.
    pub fn rate(&self, speed: f32) -> f32 {
        if self.role.moving() && speed.is_finite() {
            (speed.max(0.0) / self.natural_speed_mps).clamp(0.05, 4.0)
        } else {
            1.0
        }
    }
    /// Seek time preserving a normalized shared cycle phase.
    pub fn seek_time(&self, phase: f32, duration: f32) -> f32 {
        if !phase.is_finite() || !duration.is_finite() || duration <= 0.0 {
            return 0.0;
        }
        ((phase + self.phase_offset).rem_euclid(1.0)) * duration
    }
}
/// Validated settings loaded atomically before graph construction.
#[derive(Clone, Debug, Deserialize, Serialize, Resource)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    /// Serialized schema version.
    pub version: u16,
    /// Blend duration for ordinary state changes.
    pub transition_seconds: f32,
    /// Time to reach 95% of a lower-body action or major grounded/air posture change.
    pub posture_transition_seconds: f32,
    /// Extra contact rotation speed beyond the authored step and contact-release envelope.
    /// Authored clocks and the compensation required to hold a stationary anchor are unchanged.
    #[serde(default = "default_foot_contact_angular_speed")]
    pub foot_contact_angular_speed_radians_per_second: f32,
    /// Maximum procedural hinge-plane change in the authored calf's local basis.
    /// Source motion transports that basis without this limit; active IK plane
    /// changes remain bounded even when a reliable measurement reappears.
    #[serde(default = "default_knee_hinge_angular_speed")]
    pub knee_hinge_angular_speed_radians_per_second: f32,
    /// Bounded sole queries, terrain correction and recovery; absent v3 data uses defaults.
    #[serde(default)]
    pub terrain: terrain::TerrainConfig,
    /// Physical takeoff and landing clocks, separate from the shared gait cycle.
    pub air: air::AirConfig,
    /// Speeds below this value use a stationary pose.
    pub idle_speed_mps: f32,
    /// Forward speed at which walking becomes running.
    pub run_start_mps: f32,
    /// Forward speed at which running becomes sprinting.
    pub sprint_start_mps: f32,
    /// Width of the continuous crossfade around gait speed thresholds.
    pub gait_blend_width_mps: f32,
    /// Cadence multiplier for the walk family, without changing physical speed.
    #[serde(default = "unit_cadence")]
    pub walking_cadence: f32,
    /// Cadence multiplier for running families, without changing physical speed.
    #[serde(default = "unit_cadence")]
    pub running_cadence: f32,
    /// Eight authored movement anchors for each of the four gait families.
    pub directions: Vec<DirectionalBinding>,
    /// Nonoverlapping body regions resolved by the deepest matching root.
    pub layers: Vec<LayerDefinition>,
    /// Largest permitted positional seam in a configured repeating clip.
    pub maximum_loop_position_error_m: f32,
    /// Largest permitted angular seam in a configured repeating clip.
    pub maximum_loop_rotation_error_radians: f32,
    /// All roles exactly once; duplicates must never silently overwrite entries.
    pub bindings: Vec<Binding>,
}
fn default_foot_contact_angular_speed() -> f32 {
    20.0
}
fn unit_cadence() -> f32 {
    1.0
}
fn default_knee_hinge_angular_speed() -> f32 {
    20.0
}
impl Definition {
    /// Entry and release interval for a masked action. Legs include the root
    /// and pelvis, so their full posture uses the same slower transition as
    /// major locomotion changes; upper-body actions keep the ordinary interval.
    pub fn layer_transition_seconds(&self, layer: Layer) -> f32 {
        match layer {
            Layer::Legs => self.posture_transition_seconds,
            Layer::Torso | Layer::Arms | Layer::Head => self.transition_seconds,
        }
    }

    /// Load bounded local data or report recovery to the validated packaged copy.
    pub fn load_or_bundled(directory: &Path) -> Result<(Self, Option<String>), String> {
        let local = (|| -> Result<Self, String> {
            let file = std::fs::File::open(directory.join("animations.ron"))
                .map_err(|error| error.to_string())?;
            let mut bytes = Vec::new();
            file.take(64 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(|error| error.to_string())?;
            let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
            Self::from_ron(text)
        })();
        match local {
            Ok(definition) => Ok((definition, None)),
            Err(error) => Ok((
                Self::bundled()?,
                Some(format!(
                    "Анимации: {error}; загружены встроенные определения"
                )),
            )),
        }
    }
    /// Parse and validate external content before installing it.
    pub fn from_ron(text: &str) -> Result<Self, String> {
        if text.len() > 64 * 1024 {
            return Err("Определение анимаций превышает64КиБ".into());
        }
        let definition: Self = ron::from_str(text).map_err(|error| error.to_string())?;
        definition.validate()?;
        Ok(definition)
    }
    /// Packaged recovery copy, checked by the same schema.
    pub fn bundled() -> Result<Self, String> {
        Self::from_ron(include_str!("../../../data/animations.ron"))
    }
    /// Check all ranges, required roles and identifiers without mutating live state.
    pub fn validate(&self) -> Result<(), String> {
        let values = [
            self.transition_seconds,
            self.posture_transition_seconds,
            self.foot_contact_angular_speed_radians_per_second,
            self.knee_hinge_angular_speed_radians_per_second,
            self.idle_speed_mps,
            self.run_start_mps,
            self.sprint_start_mps,
            self.gait_blend_width_mps,
            self.walking_cadence,
            self.running_cadence,
            self.maximum_loop_position_error_m,
            self.maximum_loop_rotation_error_radians,
        ];
        if self.version != 3
            || values.iter().any(|value| !value.is_finite())
            || !(0.01..=1.0).contains(&self.transition_seconds)
            || !(0.05..=2.0).contains(&self.posture_transition_seconds)
            || self.posture_transition_seconds < self.transition_seconds
            || self.foot_contact_angular_speed_radians_per_second <= 0.0
            || self.foot_contact_angular_speed_radians_per_second > 100.0
            || self.knee_hinge_angular_speed_radians_per_second <= 0.0
            || self.knee_hinge_angular_speed_radians_per_second > 100.0
            || !(0.01..=0.5).contains(&self.idle_speed_mps)
            || self.run_start_mps <= self.idle_speed_mps
            || self.sprint_start_mps <= self.run_start_mps
            || self.sprint_start_mps > 12.0
            || !(0.05..=1.0).contains(&self.gait_blend_width_mps)
            || !(0.5..=1.5).contains(&self.walking_cadence)
            || !(0.5..=1.5).contains(&self.running_cadence)
            || self.directions.len() != 32
            || self.layers.len() != 4
            || !(0.001..=0.1).contains(&self.maximum_loop_position_error_m)
            || !(0.001..=0.2).contains(&self.maximum_loop_rotation_error_radians)
            || self.bindings.len() != Role::ALL.len()
        {
            return Err("Неверная версия/пороги/состав анимаций".into());
        }
        self.air.validate()?;
        self.terrain.validate()?;
        let mut roles = BTreeSet::new();
        for binding in &self.bindings {
            if !roles.insert(binding.role)
                || binding.clip.is_empty()
                || binding.clip.len() > 128
                || binding.clip.chars().any(char::is_control)
                || !binding.natural_speed_mps.is_finite()
                || !binding.phase_offset.is_finite()
                || !binding.source_yaw_radians.is_finite()
                || !(0.0..1.0).contains(&binding.phase_offset)
                || binding.source_yaw_radians.abs() > std::f32::consts::PI
                || (binding.role.moving()
                    && (!(0.05..=20.0).contains(&binding.natural_speed_mps) || !binding.looped))
                || (!binding.role.moving() && binding.natural_speed_mps != 0.0)
                || binding.looped
                    == matches!(binding.role, Role::JumpStart | Role::JumpLand | Role::Roll)
                || binding.role.moving() != binding.contacts.is_some()
                || binding
                    .contacts
                    .is_some_and(|contacts| contacts.iter().any(|contact| !contact.is_valid()))
            {
                return Err("Неверная привязка/скорость/фаза анимации".into());
            }
        }
        let mut directions = BTreeSet::new();
        for binding in &self.directions {
            if binding.sector >= 8
                || !directions.insert((binding.gait, binding.sector))
                || !binding.role.moving()
                || !binding.source_motion_yaw_radians.is_finite()
                || binding.source_motion_yaw_radians.abs() > std::f32::consts::PI + 0.00001
                || !binding.reverse_phase_offset.is_finite()
                || !(0.0..1.0).contains(&binding.reverse_phase_offset)
            {
                return Err("Неверные направления движения анимаций".into());
            }
        }
        let mut layers = BTreeSet::new();
        let mut roots = BTreeSet::new();
        for layer in &self.layers {
            if !layers.insert(layer.layer) || layer.roots.is_empty() || layer.roots.len() > 8 {
                return Err("Неверный состав слоёв анимации".into());
            }
            for root in &layer.roots {
                if root.is_empty() || root.len() > 64 || !roots.insert(root) {
                    return Err("Неверные корни слоёв анимации".into());
                }
            }
        }
        Ok(())
    }
    /// Resolve a role without relying on list order.
    pub fn binding(&self, role: Role) -> Option<&Binding> {
        self.bindings.iter().find(|binding| binding.role == role)
    }
    /// Current basic forward-state selector; directional layers build on these roles.
    pub fn basic_role(&self, grounded: bool, crouched: bool, speed: f32) -> Role {
        if !grounded {
            Role::JumpLoop
        } else if crouched {
            if speed > self.idle_speed_mps {
                Role::CrouchWalk
            } else {
                Role::CrouchIdle
            }
        } else if speed > self.sprint_start_mps {
            Role::Sprint
        } else if speed > self.run_start_mps {
            Role::Run
        } else if speed > self.idle_speed_mps {
            Role::Walk
        } else {
            Role::Idle
        }
    }
}
