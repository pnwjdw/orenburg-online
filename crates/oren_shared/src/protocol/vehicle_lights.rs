//! Exterior lamps of one vehicle as the server sees them: headlight beam,
//! turn signals, hazard, brake and reverse lamps and the horn. One byte in
//! the snapshot, omitted when everything is off. Broken lamps are part of the
//! damage state; the client darkens them even when switched on.
use serde::{Deserialize, Serialize};

/// Headlight beam selected with `L`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadlightBeam {
    /// Headlights off.
    Off,
    /// Dipped (low) beam.
    Low,
    /// Main (high) beam.
    High,
}

impl HeadlightBeam {
    /// Next position of the switch: off → low → high → off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Low,
            Self::Low => Self::High,
            Self::High => Self::Off,
        }
    }
}

/// Lamp state bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VehicleLights(u8);

impl VehicleLights {
    const BEAM: u8 = 0b11;
    const LEFT: u8 = 1 << 2;
    const RIGHT: u8 = 1 << 3;
    const HAZARD: u8 = 1 << 4;
    const BRAKE: u8 = 1 << 5;
    const REVERSE: u8 = 1 << 6;
    const HORN: u8 = 1 << 7;

    /// All lamps off and the horn silent.
    pub fn is_default(&self) -> bool {
        self.0 == 0
    }

    /// The beam code 3 is not a switch position.
    pub fn valid(self) -> bool {
        self.0 & Self::BEAM != Self::BEAM
    }

    /// Selected headlight beam.
    pub fn beam(self) -> HeadlightBeam {
        match self.0 & Self::BEAM {
            1 => HeadlightBeam::Low,
            2 => HeadlightBeam::High,
            _ => HeadlightBeam::Off,
        }
    }

    /// Select the headlight beam.
    pub fn with_beam(self, beam: HeadlightBeam) -> Self {
        let code = match beam {
            HeadlightBeam::Off => 0,
            HeadlightBeam::Low => 1,
            HeadlightBeam::High => 2,
        };
        Self((self.0 & !Self::BEAM) | code)
    }

    fn flag(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    fn with(self, bit: u8, on: bool) -> Self {
        Self(if on { self.0 | bit } else { self.0 & !bit })
    }

    /// Left turn signal switched on.
    pub fn left(self) -> bool {
        self.flag(Self::LEFT)
    }

    /// Right turn signal switched on.
    pub fn right(self) -> bool {
        self.flag(Self::RIGHT)
    }

    /// Hazard warning lights switched on.
    pub fn hazard(self) -> bool {
        self.flag(Self::HAZARD)
    }

    /// Brake pedal pressed: stop lamps lit.
    pub fn brake(self) -> bool {
        self.flag(Self::BRAKE)
    }

    /// Reverse gear engaged: reversing lamps lit.
    pub fn reverse(self) -> bool {
        self.flag(Self::REVERSE)
    }

    /// The horn sounds.
    pub fn horn(self) -> bool {
        self.flag(Self::HORN)
    }

    /// Whether the left side blinks (its signal or the hazard).
    pub fn left_blinks(self) -> bool {
        self.left() || self.hazard()
    }

    /// Whether the right side blinks (its signal or the hazard).
    pub fn right_blinks(self) -> bool {
        self.right() || self.hazard()
    }

    /// Set the left turn signal.
    pub fn with_left(self, on: bool) -> Self {
        self.with(Self::LEFT, on)
    }

    /// Set the right turn signal.
    pub fn with_right(self, on: bool) -> Self {
        self.with(Self::RIGHT, on)
    }

    /// Set the hazard lights.
    pub fn with_hazard(self, on: bool) -> Self {
        self.with(Self::HAZARD, on)
    }

    /// Set the stop lamps.
    pub fn with_brake(self, on: bool) -> Self {
        self.with(Self::BRAKE, on)
    }

    /// Set the reversing lamps.
    pub fn with_reverse(self, on: bool) -> Self {
        self.with(Self::REVERSE, on)
    }

    /// Set the horn.
    pub fn with_horn(self, on: bool) -> Self {
        self.with(Self::HORN, on)
    }
}

/// Blink phase of turn signals at about 1.5 Hz: lit in the first half of
/// each period. `seconds` is any steady clock.
pub fn blink_lit(seconds: f64) -> bool {
    (seconds * 1.5).fract() < 0.5
}

/// Wiper switch position, cycled with `P`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WiperMode {
    /// Parked.
    Off,
    /// One sweep every few seconds.
    Intermittent,
    /// Slow continuous sweeps.
    Slow,
    /// Fast continuous sweeps.
    Fast,
}

impl WiperMode {
    /// Next position: off → intermittent → slow → fast → off.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Intermittent,
            Self::Intermittent => Self::Slow,
            Self::Slow => Self::Fast,
            Self::Fast => Self::Off,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Intermittent => 1,
            Self::Slow => 2,
            Self::Fast => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code & 0b11 {
            1 => Self::Intermittent,
            2 => Self::Slow,
            3 => Self::Fast,
            _ => Self::Off,
        }
    }
}

/// Cabin controls of one vehicle: wipers, washer, the driver's window and
/// the interior light. One byte in the snapshot, omitted when all are off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VehicleCabin(u8);

impl VehicleCabin {
    const WASHER: u8 = 1 << 2;
    const WINDOW: u8 = 1 << 3;
    const INTERIOR: u8 = 1 << 4;

    /// Everything off and the window closed.
    pub fn is_default(&self) -> bool {
        self.0 == 0
    }

    /// Only the five defined bits may be set.
    pub fn valid(self) -> bool {
        self.0 < 1 << 5
    }

    /// Wiper switch position.
    pub fn wipers(self) -> WiperMode {
        WiperMode::from_code(self.0)
    }

    /// The washer sprays now.
    pub fn washer(self) -> bool {
        self.0 & Self::WASHER != 0
    }

    /// The driver's window is down.
    pub fn window_down(self) -> bool {
        self.0 & Self::WINDOW != 0
    }

    /// The interior light is switched on.
    pub fn interior(self) -> bool {
        self.0 & Self::INTERIOR != 0
    }

    fn with(self, bit: u8, on: bool) -> Self {
        Self(if on { self.0 | bit } else { self.0 & !bit })
    }

    /// Set the wiper switch.
    pub fn with_wipers(self, mode: WiperMode) -> Self {
        Self((self.0 & !0b11) | mode.code())
    }

    /// Set the washer.
    pub fn with_washer(self, on: bool) -> Self {
        self.with(Self::WASHER, on)
    }

    /// Set the driver's window.
    pub fn with_window_down(self, on: bool) -> Self {
        self.with(Self::WINDOW, on)
    }

    /// Set the interior light switch.
    pub fn with_interior(self, on: bool) -> Self {
        self.with(Self::INTERIOR, on)
    }
}

/// Wiper arm angle (0 parked, 1 fully up) at `seconds` for a switch
/// position; the washer runs continuous slow sweeps.
pub fn wiper_sweep(mode: WiperMode, washer: bool, seconds: f64) -> f32 {
    let (period, pause) = match (mode, washer) {
        (WiperMode::Fast, _) => (0.7, 0.0),
        (WiperMode::Slow, _) | (_, true) => (1.3, 0.0),
        (WiperMode::Intermittent, false) => (1.3, 3.0),
        (WiperMode::Off, false) => return 0.0,
    };
    let phase = seconds.rem_euclid(period + pause);
    if phase >= period {
        return 0.0;
    }
    // Up and back down in one period, easing at both ends.
    // At a tick on a cycle boundary the remainder can be a few ulps below
    // the period. Rounding to f32 here puts the sine just below zero.
    let t = phase / period;
    (std::f64::consts::PI * t).sin().max(0.0).powf(0.8) as f32
}
