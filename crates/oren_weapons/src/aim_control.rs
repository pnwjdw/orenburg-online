//! Select the presentation mode of a fictional game's authoritative attack.
use std::{f32::consts::TAU, io};

/// Data-owned limits for one fixed 60 Hz game tick.
#[derive(Clone, Copy, Debug)]
pub struct MotionRules {
    /// Maximum body turn in one game step, radians.
    pub turn_per_tick: f32,
    /// Alignment needed to release the pending ordinary attack, radians.
    pub alignment: f32,
    /// Absolute deadline for a pending ordinary attack.
    pub normal_wait_ticks: u32,
    /// Time after releasing run input while an inertial pose may start.
    pub slide_ticks: u32,
    /// Minimum horizontal game velocity for the inertial pose.
    pub slide_speed: f32,
}

impl MotionRules {
    pub(crate) fn valid(self) -> bool {
        self.turn_per_tick.is_finite()
            && (0.001..=1.0).contains(&self.turn_per_tick)
            && self.alignment.is_finite()
            && (0.001..=0.5).contains(&self.alignment)
            && (1..=9).contains(&self.normal_wait_ticks)
            && (1..=36).contains(&self.slide_ticks)
            && self.slide_speed.is_finite()
            && (0.1..=15.0).contains(&self.slide_speed)
    }
}

/// Pre-attack avatar sample taken from the simulation, once per game step.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Fixed simulation tick.
    pub tick: u64,
    /// Current model yaw, radians.
    pub body_yaw: f32,
    /// Requested camera yaw, radians.
    pub camera_yaw: f32,
    /// Horizontal speed measured by the simulation.
    pub speed: f32,
    /// Real world support underneath the avatar.
    pub grounded: bool,
    /// Current nonzero directional input.
    pub movement: bool,
    /// Simulation-confirmed run or sprint before directional input release.
    pub running: bool,
    /// Trigger level after applying queued input edges.
    pub trigger: bool,
    /// Hold the dedicated aim control.
    pub aim: bool,
    /// Gameplay state allows an attack intent this tick.
    pub hands_free: bool,
}

/// Targeting behaviour for an allowed attack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Pose follows the view until ordinary alignment or its deadline.
    Ordinary,
    /// Pose and direction are held at the authoritative body yaw.
    Semislide,
    /// Controlled aimed pose following the camera.
    Aimed,
}

/// A per-step intent. Its trigger remains subject to the equipment clock.
#[derive(Clone, Copy, Debug)]
pub struct Intent {
    /// Pose selected by the simulated input state.
    pub mode: Mode,
    /// Proposed body yaw, radians. A neutral ordinary step has no override.
    pub body_yaw: Option<f32>,
    /// Horizontal direction for a later confirmed event, radians.
    pub target_yaw: f32,
    /// Eligible trigger level, passed through the existing inventory timer.
    pub trigger: bool,
}

/// Server-owned aiming state. No animation callback can change the attack timer.
#[derive(Debug)]
pub struct AimControl {
    rules: MotionRules,
    tick: Option<u64>,
    previous_trigger: bool,
    has_open_trigger: bool,
    running_with_movement: bool,
    run_release: Option<u64>,
    pending: Option<u64>,
    slide: Option<f32>,
}

impl AimControl {
    /// Create one state machine for a new avatar with validated game rules.
    pub fn new(rules: MotionRules) -> io::Result<Self> {
        if !rules.valid() {
            return Err(invalid("invalid avatar aiming rules"));
        }
        Ok(Self {
            rules,
            tick: None,
            previous_trigger: false,
            has_open_trigger: false,
            running_with_movement: false,
            run_release: None,
            pending: None,
            slide: None,
        })
    }

    /// Observe one contiguous step and select the visual pose and attack intent.
    pub fn advance(&mut self, sample: Sample) -> io::Result<Intent> {
        if ![sample.body_yaw, sample.camera_yaw, sample.speed]
            .into_iter()
            .all(f32::is_finite)
            || sample.speed < 0.0
            || self
                .tick
                .is_some_and(|previous| previous.checked_add(1) != Some(sample.tick))
        {
            return Err(invalid("invalid avatar aiming sample"));
        }

        self.tick = Some(sample.tick);
        let pressed = sample.trigger && !self.previous_trigger;
        self.previous_trigger = sample.trigger;
        if sample.movement {
            self.run_release = None;
        } else if self.running_with_movement && sample.grounded {
            self.run_release = Some(sample.tick);
        }
        self.running_with_movement = sample.movement && sample.running && sample.grounded;
        let can_slide = sample.grounded
            && !sample.movement
            && sample.speed >= self.rules.slide_speed
            && self
                .run_release
                .is_some_and(|release| sample.tick - release <= u64::from(self.rules.slide_ticks));
        if sample.aim || !sample.hands_free || !can_slide {
            self.slide = None;
        }
        if !sample.trigger {
            self.has_open_trigger = false;
        }
        if !sample.hands_free {
            self.pending = None;
            self.has_open_trigger = false;
            self.run_release = None;
            return Ok(Self::neutral(sample));
        }

        if pressed {
            self.pending.get_or_insert(sample.tick);
            if can_slide && !sample.aim {
                self.slide = Some(sample.body_yaw);
            }
        }
        if let Some(yaw) = self.slide {
            let active = self.release_pending(sample.trigger);
            return Ok(Intent {
                mode: Mode::Semislide,
                body_yaw: Some(yaw),
                target_yaw: yaw,
                trigger: active,
            });
        }
        if !sample.aim && self.pending.is_none() && !self.has_open_trigger {
            return Ok(Self::neutral(sample));
        }

        let body = turn(sample.body_yaw, sample.camera_yaw, self.rules.turn_per_tick);
        let ready = self.pending.is_some_and(|since| {
            sample.aim
                || angle_delta(body, sample.camera_yaw).abs() <= self.rules.alignment
                || sample.tick - since >= u64::from(self.rules.normal_wait_ticks)
        });
        let trigger = if ready {
            self.release_pending(sample.trigger)
        } else {
            self.has_open_trigger && sample.trigger
        };
        Ok(Intent {
            mode: if sample.aim {
                Mode::Aimed
            } else {
                Mode::Ordinary
            },
            body_yaw: Some(body),
            target_yaw: sample.camera_yaw,
            trigger,
        })
    }

    fn release_pending(&mut self, held: bool) -> bool {
        let pending = self.pending.take().is_some();
        if pending {
            self.has_open_trigger = held;
        }
        pending || self.has_open_trigger
    }

    fn neutral(sample: Sample) -> Intent {
        Intent {
            mode: Mode::Ordinary,
            body_yaw: None,
            target_yaw: sample.body_yaw,
            trigger: false,
        }
    }
}

fn angle_delta(from: f32, to: f32) -> f32 {
    // Reduce each finite input first, so extreme wrapped values cannot overflow.
    let half = TAU * 0.5;
    (to.rem_euclid(TAU) - from.rem_euclid(TAU) + half).rem_euclid(TAU) - half
}

fn turn(from: f32, to: f32, maximum: f32) -> f32 {
    (from.rem_euclid(TAU) + angle_delta(from, to).clamp(-maximum, maximum)).rem_euclid(TAU)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
