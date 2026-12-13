//! Authored cyclic contact windows, independent of runtime foot velocity.

use serde::{Deserialize, Serialize};

/// One measured stance interval in the original authored clip's normalized phase.
/// A wrapping interval retains an end above one instead of splitting its contact.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ContactWindow {
    /// Contact onset in [0, 1).
    pub start: f32,
    /// Contact end after start, with duration strictly less than a whole cycle.
    pub end: f32,
}

impl ContactWindow {
    /// Whether this interval has finite, ordered, unambiguous cyclic boundaries.
    pub fn is_valid(self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && (0.0..1.0).contains(&self.start)
            && self.end > self.start
            && f64::from(self.end) - f64::from(self.start) < 1.0
    }

    fn progress(self, phase: f32) -> Option<(f64, f64, f64)> {
        if !self.is_valid() || !phase.is_finite() {
            return None;
        }
        let length = f64::from(self.end) - f64::from(self.start);
        let progress = (f64::from(phase) - f64::from(self.start)).rem_euclid(1.0);
        if progress > length {
            return None;
        }
        Some((progress, length, 0.04_f64.min(length * 0.2)))
    }

    /// Smooth entry and release around a full-weight stance core.
    /// Fades span at most 0.04 of a cycle and 20% of this stance at either end.
    /// Invalid windows or nonfinite phases contribute no contact.
    pub fn weight(self, phase: f32) -> f32 {
        let Some((progress, length, edge)) = self.progress(phase) else {
            return 0.0;
        };
        let amount = (progress / edge)
            .min((length - progress) / edge)
            .clamp(0.0, 1.0);
        (amount * amount * (3.0 - 2.0 * amount)) as f32
    }

    /// Whether an authored phase is inside the full-weight stance, excluding fades.
    /// This test depends only on authored phase, never on measured runtime drift.
    pub fn contains_core(self, phase: f32) -> bool {
        self.progress(phase)
            .is_some_and(|(progress, length, edge)| progress >= edge && progress <= length - edge)
    }
}
