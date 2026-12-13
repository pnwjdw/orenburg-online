//! Engine-side estimates for chassis without authored launch torque.
//!
//! The estimates are fixed properties of a gearbox. No elapsed time, measured
//! acceleration, road grip or speed error enters the requested wheel effort.
//! The actual acceleration follows from the per-wheel contact solve.

use super::PhysicsError;
use crate::{DriveLayout, Handling};

const EFFICIENCY: f32 = 0.88;
const ROLLING_COEFFICIENT: f32 = 0.01;
const AIR_DENSITY: f32 = 1.225;
// Body width times roof height is the bounding rectangle, not the silhouette.
// Allow 80% projected area and a bluff-body Cd of 0.54 for a geared vehicle.
const DRAG_AREA_FRACTION: f32 = 0.80 * 0.54;
const DEFAULT_SPREAD: f32 = 4.0;
/// Fraction of rated revs where the next ratio is selected.
pub const UPSHIFT: f32 = 0.93;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Inputs {
    mass: f32,
    rated_w: f32,
    top: f32,
    gears: u8,
    electric: bool,
    launch: Launch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Launch {
    Authored(f32),
    Estimated {
        speed: f32,
        seconds: f32,
        drive: DriveLayout,
    },
}

impl From<&Handling> for Inputs {
    fn from(h: &Handling) -> Self {
        Self {
            mass: h.mass_kg,
            rated_w: h.peak_power_kw * 1000.0,
            top: h.targets.top_speed_kmh / 3.6,
            gears: h.forward_gears,
            electric: h.single_speed_electric,
            launch: h.first_gear_tractive_force_n.map_or(
                Launch::Estimated {
                    speed: h.targets.measurement_speed_kmh / 3.6,
                    seconds: h.targets.acceleration_seconds,
                    drive: h.drive,
                },
                Launch::Authored,
            ),
        }
    }
}

/// A fixed ratio set and road resistance for the undamaged stock body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transmission {
    source: Inputs,
    area: f32,
    first_n: f32,
    spread: f32,
    power_w: f32,
    rolling_n: f32,
    drag_n_per_mps2: f32,
    shift_seconds: f32,
    upshift_share: f32,
    clutch_share: f64,
}

impl Transmission {
    /// Size a gearbox for a validated chassis and measured frontal rectangle in m².
    pub fn new(handling: &Handling, area: f32) -> Result<Self, PhysicsError> {
        if !area.is_finite() || area <= 0.0 || handling.validate().is_err() {
            return Err(PhysicsError::InvalidInput);
        }
        let source = Inputs::from(handling);
        let power_w = source.rated_w * EFFICIENCY;
        let rolling_n = ROLLING_COEFFICIENT * 9.81 * source.mass;
        let final_n = power_w / source.top;
        let mut profile = Self {
            source,
            area,
            first_n: DEFAULT_SPREAD * final_n,
            spread: DEFAULT_SPREAD,
            power_w,
            rolling_n,
            drag_n_per_mps2: (final_n - rolling_n).max(0.0) / source.top.powi(2),
            shift_seconds: 0.16,
            upshift_share: 0.0,
            clutch_share: 0.93,
        };
        match source.launch {
            Launch::Authored(force) => profile.first_n = force,
            Launch::Estimated {
                speed,
                seconds,
                drive,
            } if (2..=5).contains(&source.gears) => {
                // A short final drive can set top speed well below the aero limit.
                // Treating all spare power as wind resistance makes e.g. a tractor
                // experience enormous drag even at walking pace.
                profile.drag_n_per_mps2 = profile
                    .drag_n_per_mps2
                    .min(0.5 * AIR_DENSITY * DRAG_AREA_FRACTION * area);
                profile.shift_seconds = 0.11;
                profile.size_gears(speed, seconds, drive);
                profile.configure_automatic(drive);
            }
            // Direct drives and close-ratio 6+ speed boxes retain their existing
            // rated torque range and shift calibration.
            Launch::Estimated { speed, seconds, .. } => {
                profile.first_n = profile.first_n.max(2.5 * source.mass * speed / seconds);
            }
        }
        Ok(profile)
    }

    fn configure_automatic(&mut self, drive: DriveLayout) {
        // Stock data lacks a converter/lock-up map. Interpolate from a simple
        // interrupting automatic to a power-shift box over 70–95 kW/tonne.
        // The intermediate clutches share the input, never sum two gear torques.
        let kw_per_tonne = self.source.rated_w / self.source.mass;
        let coupling = ((kw_per_tonne - 70.0) / 25.0).clamp(0.0, 1.0);
        self.upshift_share = 0.90 * coupling;
        // A transaxle has fewer losses than a separate prop shaft or transfer
        // case. Lock-up affects wheel power, not body drag or engine rating.
        let locked = match drive {
            DriveLayout::Fwd => 0.95,
            DriveLayout::Rwd => 0.925,
            DriveLayout::Awd { .. } => 0.90,
        };
        self.power_w = self.source.rated_w * (EFFICIENCY + coupling * (locked - EFFICIENCY));
        // Contact torque is the road reaction. At launch the clutch also turns
        // the driven wheels. The stock inertia gives I / (mass * radius²)
        // of about .01 per wheel. The wheel solver still enforces the tire
        // ellipse independently and spends that torque on angular momentum.
        let wheel_count = if matches!(drive, DriveLayout::Awd { .. }) {
            4.0
        } else {
            2.0
        };
        let rolling_share = 1.0 + wheel_count * 1.2 / (1250.0 * 0.31 * 0.31);
        self.clutch_share = 0.99 + f64::from(coupling) * (rolling_share - 0.99);
    }

    /// Recalculate only on a change of relevant engine or gearbox data.
    pub fn refresh(&mut self, handling: &Handling) -> Result<(), PhysicsError> {
        if self.source != Inputs::from(handling) {
            *self = Self::new(handling, self.area)?;
        }
        Ok(())
    }

    fn size_gears(&mut self, speed: f32, seconds: f32, drive: DriveLayout) {
        let top = self.source.top;
        let gears = self.source.gears;
        let widest = if gears == 2 { 2.0 } else { DEFAULT_SPREAD };
        let road_n = self.rolling_n + self.drag_n_per_mps2 * top.powi(2);
        let split = match drive {
            DriveLayout::Awd { front_share } => (front_share * 2.0 - 1.0).abs(),
            DriveLayout::Fwd | DriveLayout::Rwd => 1.0,
        };
        // Account for spinning inertia and slip. A given effort concentrated
        // on one axle needs more slip than the same effort shared by both.
        let demand = (self.source.mass * speed.powi(2) / (seconds * self.power_w)).min(1.0);
        let effective_mass = self.source.mass * (1.09 + 0.12 * split * demand.powi(2));
        self.spread = widest;
        // Estimate the peak force at the first ratio, then adjust the ratio
        // span to leave torque in reserve in top gear. Three static passes
        // suffice for the short boxes. No calibration takes place on the road.
        for _ in 0..3 {
            let mut inertia = 0.0;
            let mut resistance = 0.0;
            let mut shifts = 0.0;
            let mut from = 0.0;
            for gear in 1..=gears {
                let ratio = self.ratio(gear);
                let to = if gear < gears {
                    speed.min(UPSHIFT * top / ratio)
                } else {
                    speed
                };
                let mid = 0.5 * (from + to);
                let weight =
                    (to - from) / speed * self.spread / (ratio * torque_curve(mid * ratio / top));
                inertia += weight * effective_mass;
                resistance += weight * (self.rolling_n + self.drag_n_per_mps2 * mid.powi(2));
                if to >= speed {
                    break;
                }
                shifts += self.shift_seconds;
                from = to;
            }
            let powered_time = (seconds - shifts).max(seconds * 0.6);
            self.first_n = (inertia * speed / powered_time + resistance).max(1.5 * road_n);
            let spread = (self.first_n / (1.2 * road_n)).clamp(1.5, widest);
            if self.spread == spread {
                break;
            }
            self.spread = spread;
        }
    }

    /// Forward ratio relative to top gear, geometrically spaced.
    pub fn ratio(&self, gear: u8) -> f32 {
        let count = self.source.gears;
        if count == 1 {
            return 1.0;
        }
        let position = f32::from(count - gear.clamp(1, count)) / f32::from(count - 1);
        self.spread.powf(position)
    }

    /// Time spent exchanging ratios.
    pub fn shift_seconds(&self) -> f32 {
        self.shift_seconds
    }

    /// Share of the incoming gear torque transmitted during a powered upshift.
    pub fn upshift_share(&self) -> f32 {
        self.upshift_share
    }

    /// Launch clutch input torque relative to the available road reaction.
    pub fn clutch_share(&self) -> f64 {
        self.clutch_share
    }

    /// Unsigned force before throttle, engine curve and tire contact limits.
    /// A spinning axle and a coasting body both limit the available power.
    pub fn available_force(&self, gear: i8, reduction: f32, speed: f32, power_share: f32) -> f32 {
        let share = if gear < 0 {
            0.65
        } else if self.source.electric {
            1.0
        } else {
            self.ratio(gear as u8) / self.spread
        };
        let demand = self.first_n * share * reduction;
        demand.min(self.power_w / speed.abs().max(1.0)) * power_share.clamp(0.0, 1.0)
    }

    /// Signed force to subtract along the forward axis. Damage reduces engine
    /// power, but cannot make the body more aerodynamic.
    pub fn resistance(&self, speed: f32, supported: bool) -> f32 {
        let rolling = if supported {
            self.rolling_n * (speed / 0.5).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.drag_n_per_mps2 * speed.abs() * speed + rolling
    }
}

/// Relative engine torque including the high-RPM falloff.
pub fn torque_curve(fraction: f32) -> f32 {
    (0.72 + 0.28 * (fraction / 0.7).min(1.0)) * ((1.07 - fraction) / 0.10).clamp(0.0, 1.0)
}
