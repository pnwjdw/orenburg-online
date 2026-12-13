//! Physical motion events own airborne and landing clocks independently of gait phase.

use super::Role;
use oren_shared::{
    MotionChange, MotionTransition, SIMULATION_HZ, SurfaceSampleStamp, TakeoffCause, Validate,
};
use serde::{Deserialize, Serialize};

pub(crate) const ROLL_MIN_DROP_METERS: f32 = 1.5;
pub(crate) const ROLL_MAX_DROP_METERS: f32 = 4.0;
pub(crate) const ROLL_CONTROL_LOCK_SECONDS: f32 = 2.55;

/// One f32 rounding step can arise from subtracting the two measured contact positions.
pub(crate) fn is_roll_drop(height_m: f32, minimum_m: f32, maximum_m: f32) -> bool {
    height_m > minimum_m.next_up() && height_m <= maximum_m
}

/// Playback durations for complete authored clips, rather than cropped clip segments.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AirConfig {
    /// Time allocated to the complete authored takeoff clip.
    pub start_seconds: f32,
    /// Time allocated to the complete ordinary landing clip.
    pub land_seconds: f32,
    /// Time allocated to the complete heavy landing roll.
    pub roll_seconds: f32,
    /// Lower bound for a roll, allowing one f32 rounding step in the measured drop.
    pub hard_landing_height_m: f32,
}

impl AirConfig {
    /// Reject invalid clocks before replacing a live definition.
    pub fn validate(&self) -> Result<(), String> {
        if [self.start_seconds, self.land_seconds, self.roll_seconds]
            .into_iter()
            .any(|value| !value.is_finite() || !(0.05..=5.0).contains(&value))
            || !self.hard_landing_height_m.is_finite()
            || !(0.05..=8.0).contains(&self.hard_landing_height_m)
        {
            return Err("Неверные длительности или высота воздушных анимаций".into());
        }
        Ok(())
    }

    /// Real time occupied by a one-shot role; loops retain their authored duration.
    pub fn duration(&self, role: Role) -> Option<f32> {
        match role {
            Role::JumpStart => Some(self.start_seconds),
            Role::JumpLand => Some(self.land_seconds),
            Role::Roll => Some(self.roll_seconds),
            _ => None,
        }
    }
}

/// Current physical presentation stage; it never predicts an unaccepted jump request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum AirState {
    /// Ordinary standing, crouching or directional gait blending.
    #[default]
    Grounded,
    /// Accepted jump playing its complete authored takeoff.
    JumpStart,
    /// Airborne after takeoff, falling from a ledge or awaiting ground contact.
    Airborne,
    /// Confirmed ordinary landing recovery.
    Landing,
    /// Confirmed heavy landing recovery with an authored roll.
    Rolling,
}

/// Share of the directional gait blended into an ordinary landing at a given
/// horizontal speed (m/s): none from a standstill, all of it from a walk on.
/// The in-place landing clip under a body still moving slid its feet: at a
/// walk (1.6 m/s) the old share of 0.27 left them gliding at 1.5 m/s.
pub fn landing_gait_share(horizontal_speed: f32) -> f32 {
    if !horizontal_speed.is_finite() {
        return 0.0;
    }
    let t = ((horizontal_speed - 0.2) / (1.2 - 0.2)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Grounded state and interpolation bracket for the current character view.
#[derive(Clone, Copy)]
pub(crate) struct AirPresentation {
    pub(crate) grounded: bool,
    pub(crate) stamp: Option<SurfaceSampleStamp>,
}

impl AirPresentation {
    fn reached(self, tick: u64) -> bool {
        self.stamp.is_none_or(|stamp| {
            if tick <= stamp.older_tick {
                true
            } else if tick > stamp.newer_tick {
                false
            } else {
                // Use the same relative division as the snapshot timeline. In
                // particular, don't round a bracket just short of contact up.
                let event_fraction =
                    (tick - stamp.older_tick) as f64 / (stamp.newer_tick - stamp.older_tick) as f64;
                stamp.alpha >= event_fraction
            }
        })
    }
}

/// Owner-local event cursor and clock, retained when a character changes its visible skin.
#[derive(Clone, Debug, Default)]
pub struct AirController {
    state: AirState,
    elapsed: f32,
    serial: u64,
    event_tick: u64,
    last_change: Option<MotionChange>,
    pending_roll: Option<MotionTransition>,
}

impl AirController {
    /// Current stage after event reconciliation and physical contact checks.
    pub fn state(&self) -> AirState {
        self.state
    }
    /// Elapsed real seconds in the current stage, independent of the gait cycle.
    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }
    /// Highest consumed authoritative transition identity, including coalesced changes.
    pub fn serial(&self) -> u64 {
        self.serial
    }
    /// Authoritative tick of the latest consumed change.
    pub fn event_tick(&self) -> u64 {
        self.event_tick
    }
    /// Latest accepted physical event, retained for diagnostics after recovery completes.
    pub fn last_change(&self) -> Option<MotionChange> {
        self.last_change
    }
    /// Exclusive body motion requested by the physical stage, or ordinary gait control.
    pub fn role(&self) -> Option<Role> {
        match self.state {
            AirState::Grounded => None,
            AirState::JumpStart => Some(Role::JumpStart),
            AirState::Airborne => Some(Role::JumpLoop),
            AirState::Landing => Some(Role::JumpLand),
            AirState::Rolling => Some(Role::Roll),
        }
    }

    /// Consume fresh events and a snapshot baseline without replaying obsolete takeoffs.
    ///
    /// A delayed event starts at its measured simulation age. Repeated snapshots never
    /// rewind that clock. A newer reliable event may precede its snapshot by one delivery;
    /// its physical contact state wins until the snapshot's tick catches up.
    pub fn update(
        &mut self,
        config: &AirConfig,
        grounded: bool,
        latest: Option<MotionTransition>,
        tick: u64,
        events: impl IntoIterator<Item = MotionTransition>,
        dt: f32,
    ) {
        self.update_presented(
            config,
            AirPresentation {
                grounded,
                stamp: None,
            },
            latest,
            tick,
            events,
            dt,
        );
    }

    /// Keep a heavy landing available until its character pose has reached contact.
    pub(crate) fn update_presented(
        &mut self,
        config: &AirConfig,
        presentation: AirPresentation,
        latest: Option<MotionTransition>,
        tick: u64,
        events: impl IntoIterator<Item = MotionTransition>,
        dt: f32,
    ) {
        let clamped_frame = dt.is_finite() && dt > 0.1;
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.elapsed = (self.elapsed + dt).min(86_400.0);
        let newest = self
            .pending_roll
            .take()
            .into_iter()
            .chain(latest)
            .chain(events)
            .filter(|event| event.serial > self.serial && event.validate().is_ok())
            .max_by_key(|event| event.serial);
        let rolls = newest.is_some_and(|event| {
            matches!(
                event.change,
                MotionChange::Landed { fall_height_m, .. }
                    if is_roll_drop(fall_height_m, config.hard_landing_height_m, ROLL_MAX_DROP_METERS)
            )
        });
        let waiting_for_contact =
            rolls && newest.is_some_and(|event| !presentation.reached(event.tick));
        if waiting_for_contact {
            self.pending_roll = newest;
        }
        if let Some(event) = newest.filter(|_| !waiting_for_contact) {
            self.serial = event.serial;
            self.event_tick = event.tick;
            self.last_change = Some(event.change);
            self.elapsed = (tick.saturating_sub(event.tick) as f64 / f64::from(SIMULATION_HZ))
                .min(86_400.0) as f32;
            self.state = match event.change {
                MotionChange::Takeoff {
                    cause: TakeoffCause::Jump,
                } => AirState::JumpStart,
                MotionChange::Takeoff {
                    cause: TakeoffCause::Ledge,
                } => AirState::Airborne,
                MotionChange::Landed { .. } if rolls => AirState::Rolling,
                MotionChange::Landed { .. } => AirState::Landing,
            };
        }
        let grounded = if waiting_for_contact {
            false
        } else if tick > 0 && self.event_tick > tick {
            matches!(self.last_change, Some(MotionChange::Landed { .. }))
        } else {
            presentation.grounded
        };
        if grounded && matches!(self.state, AirState::JumpStart | AirState::Airborne) {
            self.state = AirState::Grounded;
            self.elapsed = 0.0;
        } else if !grounded
            && matches!(
                self.state,
                AirState::Grounded | AirState::Landing | AirState::Rolling
            )
        {
            self.state = AirState::Airborne;
            self.elapsed = 0.0;
        }
        let age = (tick.saturating_sub(self.event_tick) as f64 / f64::from(SIMULATION_HZ))
            .min(86_400.0) as f32;
        let floor = match (self.last_change, self.state) {
            (
                Some(MotionChange::Takeoff {
                    cause: TakeoffCause::Jump,
                }),
                AirState::Airborne,
            ) => (age - config.start_seconds).max(0.0),
            (
                Some(MotionChange::Takeoff {
                    cause: TakeoffCause::Jump,
                }),
                AirState::JumpStart,
            )
            | (
                Some(MotionChange::Takeoff {
                    cause: TakeoffCause::Ledge,
                }),
                AirState::Airborne,
            )
            | (Some(MotionChange::Landed { .. }), AirState::Landing | AirState::Rolling) => age,
            _ => 0.0,
        };
        // Reconcile time discarded by the render-step clamp after a real stall.
        // Normal snapshot delivery can batch two ticks into one render frame;
        // it must not accelerate an already accepted pose at an unchanged rate.
        // Fresh events above still initialize from their authoritative age.
        if clamped_frame {
            self.elapsed = self.elapsed.max(floor);
        }
        match self.state {
            AirState::JumpStart if self.elapsed >= config.start_seconds => {
                self.state = AirState::Airborne;
                self.elapsed -= config.start_seconds;
            }
            AirState::Landing if self.elapsed >= config.land_seconds => {
                self.state = AirState::Grounded;
                self.elapsed = 0.0;
            }
            AirState::Rolling if self.elapsed >= config.roll_seconds => {
                self.state = AirState::Grounded;
                self.elapsed = 0.0;
            }
            _ => {}
        }
    }
}
