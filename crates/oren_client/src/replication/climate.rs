//! Climate interpolation on the same presented tick as characters and geometry.

use bevy::math::Vec3;
use oren_shared::{
    CLIMATE_INTERVAL_TICKS, ClimateAir, ClimateFrame, ClimateSurfaceLayers, ClimateSurfaces,
    SurfaceSampleStamp,
};
use std::collections::VecDeque;

const HISTORY: usize = 8;
// One skipped periodic sample can still be bracketed without extrapolation.
const MAX_GAP: u64 = 2 * CLIMATE_INTERVAL_TICKS;

#[derive(Default)]
pub(super) struct ClimateTimeline {
    frames: VecDeque<ClimateFrame>,
    held_layers: Option<ClimateSurfaces>,
}

impl ClimateTimeline {
    pub(super) fn push(&mut self, next: ClimateFrame) -> bool {
        if self
            .frames
            .back()
            .is_some_and(|latest| next.time.tick <= latest.time.tick)
        {
            return false;
        }
        if self.frames.len() == HISTORY {
            self.frames.pop_front();
        }
        self.frames.push_back(next);
        true
    }

    pub(super) fn raw_at_tick(&self, tick: u64) -> Option<ClimateFrame> {
        self.frames
            .iter()
            .rev()
            .copied()
            .find(|frame| frame.time.tick <= tick)
            .filter(|frame| tick - frame.time.tick < CLIMATE_INTERVAL_TICKS)
    }

    pub(super) fn present(
        &mut self,
        stamp: Option<SurfaceSampleStamp>,
    ) -> (Option<ClimateFrame>, ClimateSurfaces) {
        let Some((frame, fresh)) = stamp.and_then(|stamp| self.sample(stamp)) else {
            return (None, self.held_layers.unwrap_or_default());
        };
        self.held_layers = Some(frame.surfaces);
        (fresh.then_some(frame), frame.surfaces)
    }

    pub(super) fn presented_layers(&self) -> Option<ClimateSurfaces> {
        self.held_layers
    }

    fn sample(&self, stamp: SurfaceSampleStamp) -> Option<(ClimateFrame, bool)> {
        if !(0.0..=1.0).contains(&stamp.alpha) {
            return None;
        }
        let interval = stamp.newer_tick.checked_sub(stamp.older_tick)?;
        let elapsed = interval as f64 * stamp.alpha;
        let tick = stamp.older_tick.checked_add(elapsed.floor() as u64)?;
        let mut window = self.frames.iter().rev();
        let mut newer = None;
        let older = loop {
            let clip = *window.next()?;
            if clip.time.tick <= tick {
                break clip;
            }
            newer = Some(clip);
        };
        let age = tick - older.time.tick;
        if age > MAX_GAP || (age == MAX_GAP && elapsed.fract() != 0.0) {
            return Some((older, false));
        }
        let Some(newer) = newer.filter(|next| next.time.tick - older.time.tick <= MAX_GAP) else {
            return Some((older, true));
        };
        let portion = (age as f64 + elapsed.fract()) / (newer.time.tick - older.time.tick) as f64;
        Some((blend(older, newer, portion), true))
    }
}

fn blend(mut first: ClimateFrame, last: ClimateFrame, t: f64) -> ClimateFrame {
    let mix = |a, b| super::lerp(a, b, t);
    let before = Vec3::from_array(first.atmosphere.sun_direction);
    let after = Vec3::from_array(last.atmosphere.sun_direction);
    // A manual /time can move the source across the sky in one fixed tick.
    // Use the closest exact side rather than inventing a path through that jump.
    let sun = if before.dot(after) <= 0.0 {
        if t < 0.5 { before } else { after }
    } else {
        before.lerp(after, t as f32).normalize()
    };
    first.atmosphere.sun_direction = sun.to_array();
    first.atmosphere.cloud = mix(first.atmosphere.cloud, last.atmosphere.cloud);
    first.atmosphere.humidity = mix(first.atmosphere.humidity, last.atmosphere.humidity);
    first.atmosphere.visibility_m =
        mix(first.atmosphere.visibility_m, last.atmosphere.visibility_m);
    let temperature_c = mix(first.air.temperature_c, last.air.temperature_c);
    let snow = mix(first.air.snow, last.air.snow);
    let rain = mix(first.air.rain, last.air.rain);
    first.air = ClimateAir {
        kind: first.air.kind,
        temperature_c,
        rain: if temperature_c < 1.0 {
            rain
        } else {
            (rain + snow).min(1.0)
        },
        snow: if temperature_c < 1.0 { snow } else { 0.0 },
        wind_xz_mps: std::array::from_fn(|axis| {
            mix(first.air.wind_xz_mps[axis], last.air.wind_xz_mps[axis])
        }),
    };
    let surface = |older: ClimateSurfaceLayers, newer: ClimateSurfaceLayers| ClimateSurfaceLayers {
        film: mix(older.film, newer.film),
        puddle: mix(older.puddle, newer.puddle),
        snow: mix(older.snow, newer.snow),
        ice: mix(older.ice, newer.ice),
    };
    first.surfaces = ClimateSurfaces {
        asphalt: surface(first.surfaces.asphalt, last.surfaces.asphalt),
        puddle_asphalt: surface(first.surfaces.puddle_asphalt, last.surfaces.puddle_asphalt),
        paving: surface(first.surfaces.paving, last.surfaces.paving),
        ground: surface(first.surfaces.ground, last.surfaces.ground),
        metal: surface(first.surfaces.metal, last.surfaces.metal),
    };
    first
}
