//! A bounded presentation timeline made exclusively from actual server packets.

use super::{Instant, SIMULATION_HZ, SurfaceSampleStamp, VecDeque, WorldSnapshot};

pub(super) const MAX_PRESENTATION_SNAPSHOTS: usize = 256;
const CATCH_UP_RATE: f64 = 1.25;
const TARGET_LAG_TICKS: f64 = 2.0;

/// Keep integer ticks separate: casting a large absolute u64 tick to f64 would
/// lose a whole simulation step after sufficiently long operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cursor {
    tick: u64,
    fraction: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PresentationClock {
    cursor: Cursor,
    anchored: Instant,
    rate: f64,
}

impl PresentationClock {
    pub(super) fn new(tick: u64, anchored: Instant) -> Self {
        Self {
            cursor: Cursor {
                tick,
                fraction: 0.0,
            },
            anchored,
            rate: 1.0,
        }
    }

    pub(super) fn cursor(self) -> Cursor {
        self.cursor
    }

    pub(super) fn at(self, now: Instant, latest: u64) -> Cursor {
        let advance = now.saturating_duration_since(self.anchored).as_secs_f64()
            * f64::from(SIMULATION_HZ)
            * self.rate;
        let remaining = (latest - self.cursor.tick) as f64 - self.cursor.fraction;
        if advance >= remaining {
            return Cursor {
                tick: latest,
                fraction: 0.0,
            };
        }
        let ticks = self.cursor.fraction + advance;
        Cursor {
            tick: self.cursor.tick + ticks.floor() as u64,
            fraction: ticks.fract(),
        }
    }

    pub(super) fn rebase(self, now: Instant, old_latest: u64) -> Self {
        Self {
            cursor: self.at(now, old_latest),
            anchored: now.max(self.anchored),
            rate: self.rate,
        }
    }

    pub(super) fn follow(&mut self, latest: u64, established: bool) {
        let lag = (latest - self.cursor.tick) as f64 - self.cursor.fraction;
        // The first real pair establishes the ordinary 1x cadence. Afterwards
        // only the rate changes; no packet may jump the already displayed cursor.
        self.rate = if established && lag > TARGET_LAG_TICKS {
            CATCH_UP_RATE
        } else {
            1.0
        };
    }
}

/// Remove only fully traversed history; never discard a future turn or curve.
pub(super) fn consumed_prefix(history: &VecDeque<WorldSnapshot>, cursor: Cursor) -> usize {
    let mut count = 0;
    while count + 1 < history.len() && history[count + 1].tick <= cursor.tick {
        count += 1;
    }
    count
}

pub(super) fn bracket(
    history: &VecDeque<WorldSnapshot>,
    cursor: Cursor,
) -> Option<(&WorldSnapshot, &WorldSnapshot, SurfaceSampleStamp)> {
    let first = history.front()?;
    if history.len() == 1 {
        return Some((
            first,
            first,
            SurfaceSampleStamp {
                older_tick: first.tick,
                newer_tick: first.tick,
                alpha: 1.0,
            },
        ));
    }
    let upper = history
        .iter()
        .position(|state| {
            state.tick > cursor.tick || (state.tick == cursor.tick && cursor.fraction == 0.0)
        })
        .unwrap_or(history.len() - 1)
        .max(1);
    let older = &history[upper - 1];
    let newer = &history[upper];
    let offset = (cursor.tick - older.tick) as f64 + cursor.fraction;
    let alpha = (offset / (newer.tick - older.tick) as f64).clamp(0.0, 1.0);
    Some((
        older,
        newer,
        SurfaceSampleStamp {
            older_tick: older.tick,
            newer_tick: newer.tick,
            alpha,
        },
    ))
}
