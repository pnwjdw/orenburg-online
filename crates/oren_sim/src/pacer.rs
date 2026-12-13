//! Real-time scheduling without rounded per-step duration accumulation.

use crate::SimError;
use oren_shared::SIMULATION_HZ;
use std::time::{Duration, Instant};

/// Independent simulation worker cadence. Late steps catch up instead of being skipped.
pub struct FixedStepPacer {
    origin: Instant,
    completed: u64,
}

impl Default for FixedStepPacer {
    fn default() -> Self {
        Self::new()
    }
}

impl FixedStepPacer {
    /// Start measuring real time after world construction has completed.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            completed: 0,
        }
    }

    /// Wait after one completed step; deadlines derive from total integer ticks.
    /// Each sleep is at most one ordinary step when the caller follows the contract.
    pub fn wait_after_step(&mut self) -> Result<(), SimError> {
        let completed = self
            .completed
            .checked_add(1)
            .ok_or(SimError::Invariant("pacer tick exhausted"))?;
        let elapsed = tick_duration(completed);
        let deadline = self
            .origin
            .checked_add(elapsed)
            .ok_or(SimError::Invariant("pacer deadline exhausted"))?;
        self.completed = completed;
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        Ok(())
    }
}

fn tick_duration(ticks: u64) -> Duration {
    let hz = u64::from(SIMULATION_HZ);
    let seconds = ticks / hz;
    let nanos = (ticks % hz) * 1_000_000_000 / hz;
    Duration::new(seconds, nanos as u32)
}
