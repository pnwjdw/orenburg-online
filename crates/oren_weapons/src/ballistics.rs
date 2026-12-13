//! Projectile flight, spread, recoil, damage zones and material penetration.
//!
//! Everything here is deterministic fixed-step game logic. Rendering, sound
//! and animation consume the produced events; they never drive this state.

use serde::Deserialize;

/// Gravity acceleration applied to every projectile, m/s².
pub const GRAVITY: f32 = 9.81;
/// A projectile can pass through at most this many thin obstacles.
pub const MAX_PENETRATIONS: u8 = 3;

/// World-space vector as used by the wire protocol.
pub type Vec3 = [f32; 3];

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn length(a: Vec3) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn normalized(a: Vec3) -> Option<Vec3> {
    let l = length(a);
    (l.is_finite() && l > 1e-6).then(|| scale(a, 1.0 / l))
}

/// Direction for a camera yaw and pitch, matching the character motor and
/// the camera: forward is `rotation_y(yaw) * -Z`, positive pitch looks up.
pub fn direction(yaw: f32, pitch: f32) -> Vec3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    [-sy * cp, sp, -cy * cp]
}

/// Yaw and pitch of a direction vector, the inverse of [`direction`].
pub fn angles(direction: Vec3) -> (f32, f32) {
    let horizontal = (direction[0] * direction[0] + direction[2] * direction[2]).sqrt();
    (
        (-direction[0]).atan2(-direction[2]),
        direction[1].atan2(horizontal),
    )
}

/// Small deterministic generator (SplitMix64). Seeds come from the tick and
/// shooter identity, so replays and headless tests reproduce every pellet.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u64);

impl Rng {
    /// Create a generator from a seed.
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Next uniformly distributed 64-bit value.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform value in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform value in `[-1, 1)`.
    pub fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

/// Character posture used by spread and recoil multipliers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Posture {
    /// Standing still on the ground.
    Standing,
    /// Crouched on the ground.
    Crouching,
    /// Walking or running on the ground.
    Moving,
    /// In the air.
    Airborne,
}

impl Posture {
    /// Recoil multiplier from the specification: 1.0, 0.75, 1.3 and 2.0.
    pub fn recoil_scale(self) -> f32 {
        match self {
            Self::Standing => 1.0,
            Self::Crouching => 0.75,
            Self::Moving => 1.3,
            Self::Airborne => 2.0,
        }
    }
}

/// Damage zone of a character or training dummy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Head, multiplier 2.0 by default.
    Head,
    /// Torso, multiplier 1.0 by default.
    Torso,
    /// Arms and legs, multiplier 0.8 by default.
    Limb,
}

/// Zone multipliers loaded from data.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneScale {
    /// Head multiplier.
    pub head: f32,
    /// Torso multiplier.
    pub torso: f32,
    /// Limb multiplier.
    pub limb: f32,
}

impl Default for ZoneScale {
    fn default() -> Self {
        Self {
            head: 2.0,
            torso: 1.0,
            limb: 0.8,
        }
    }
}

impl ZoneScale {
    /// Multiplier of one zone.
    pub fn of(&self, zone: Zone) -> f32 {
        match zone {
            Zone::Head => self.head,
            Zone::Torso => self.torso,
            Zone::Limb => self.limb,
        }
    }

    /// Zone for a hit height relative to the feet of a 1.8 m character.
    pub fn zone_at(height_above_feet: f32, character_height: f32) -> Zone {
        let ratio = height_above_feet / character_height.max(0.1);
        if ratio >= 0.86 {
            Zone::Head
        } else if ratio >= 0.48 {
            Zone::Torso
        } else {
            Zone::Limb
        }
    }
}

/// Health and armor; armor absorbs damage first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vitals {
    /// Remaining health, 0..=100.
    pub health: f32,
    /// Remaining armor, 0..=100.
    pub armor: f32,
}

impl Default for Vitals {
    fn default() -> Self {
        Self {
            health: 100.0,
            armor: 100.0,
        }
    }
}

impl Vitals {
    /// Apply damage, armor first. Returns `(armor_taken, health_taken)`.
    pub fn apply(&mut self, damage: f32) -> (f32, f32) {
        let damage = damage.max(0.0);
        let armor = damage.min(self.armor);
        self.armor -= armor;
        let health = (damage - armor).min(self.health);
        self.health -= health;
        (armor, health)
    }

    /// The character or dummy is down.
    pub fn dead(&self) -> bool {
        self.health <= 0.0
    }
}

/// Spread rules of one weapon, degrees.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spread {
    /// Cone half-angle from the hip when still.
    pub hip: f32,
    /// Cone half-angle while aiming when still.
    pub aim: f32,
    /// Added while moving.
    pub moving: f32,
    /// Added while airborne.
    pub airborne: f32,
    /// Multiplier while crouched.
    pub crouch_scale: f32,
    /// Bloom added per shot of a burst.
    pub per_shot: f32,
    /// Upper bound of bloom.
    pub max_bloom: f32,
    /// Bloom recovery, degrees per second.
    pub recovery: f32,
    /// Pellet cone half-angle (shotgun), added on top of spread.
    pub pellet_cone: f32,
}

/// Recoil pattern of one weapon, degrees.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recoil {
    /// Per-shot (pitch up, yaw right) kicks; the last entry repeats.
    pub pattern: Vec<[f32; 2]>,
    /// Random deviation added to each kick component.
    pub jitter: f32,
    /// Fraction of the accumulated kick that returns after firing stops.
    pub return_fraction: f32,
    /// Speed of the return, degrees per second.
    pub return_speed: f32,
    /// Multiplier while aiming down sights.
    pub aim_scale: f32,
    /// Ticks without a shot after which a burst is considered finished.
    pub reset_ticks: u32,
}

/// Flight and damage rules of one weapon.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ballistics {
    /// Damage of one projectile (one pellet for a shotgun).
    pub damage: f32,
    /// Projectiles per shot.
    pub pellets: u8,
    /// Muzzle velocity, m/s. Zero for melee.
    pub muzzle_velocity: f32,
    /// Maximum range, m.
    pub range: f32,
    /// Spread rules.
    pub spread: Spread,
    /// Recoil rules.
    pub recoil: Recoil,
    /// Time to enter aiming, ms (0.15–0.25 s).
    pub aim_in_ms: u16,
    /// Scope sway amplitude, degrees (scoped weapons only).
    pub sway: f32,
    /// Every n-th shot leaves a tracer; 0 disables tracers.
    pub tracer_every: u8,
}

impl Ballistics {
    /// Validate ranges so bad data never reaches the simulation.
    pub fn valid(&self) -> bool {
        let s = &self.spread;
        let r = &self.recoil;
        let finite = [
            self.damage,
            self.muzzle_velocity,
            self.range,
            s.hip,
            s.aim,
            s.moving,
            s.airborne,
            s.crouch_scale,
            s.per_shot,
            s.max_bloom,
            s.recovery,
            s.pellet_cone,
            r.jitter,
            r.return_fraction,
            r.return_speed,
            r.aim_scale,
            self.sway,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0);
        finite
            && self.damage > 0.0
            && self.pellets >= 1
            && self.pellets <= 16
            && self.range > 0.0
            && self.range <= 1000.0
            && self.muzzle_velocity <= 2000.0
            && (150..=250).contains(&self.aim_in_ms)
            && s.hip >= s.aim
            && s.crouch_scale <= 1.0
            && r.return_fraction <= 1.0
            && !r.pattern.is_empty()
            && r.pattern.len() <= 64
            && r.pattern
                .iter()
                .flatten()
                .all(|v| v.is_finite() && v.abs() <= 30.0)
    }

    /// Melee weapons resolve instantly within their reach.
    pub fn melee(&self) -> bool {
        self.muzzle_velocity == 0.0
    }

    /// Distance falloff: full damage up to half range, then linearly down to
    /// half damage at the maximum range.
    pub fn damage_at(&self, distance: f32) -> f32 {
        let half = self.range * 0.5;
        if distance <= half {
            self.damage
        } else {
            let t = ((distance - half) / half).clamp(0.0, 1.0);
            self.damage * (1.0 - 0.5 * t)
        }
    }
}

/// Bloom state of a weapon's spread.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpreadState {
    bloom: f32,
}

impl SpreadState {
    /// Current cone half-angle in degrees for the posture and aim state.
    pub fn current(&self, spread: &Spread, posture: Posture, aiming: bool, scoped: bool) -> f32 {
        if aiming && scoped {
            // The optic has no spread; sway replaces it.
            return 0.0;
        }
        let base = if aiming { spread.aim } else { spread.hip };
        let posture_add = match posture {
            Posture::Moving => spread.moving,
            Posture::Airborne => spread.airborne,
            _ => 0.0,
        };
        let crouch = if posture == Posture::Crouching {
            spread.crouch_scale
        } else {
            1.0
        };
        (base + posture_add + self.bloom) * crouch
    }

    /// Register one shot.
    pub fn fire(&mut self, spread: &Spread) {
        self.bloom = (self.bloom + spread.per_shot).min(spread.max_bloom);
    }

    /// Recover for one fixed step of `dt` seconds.
    pub fn recover(&mut self, spread: &Spread, dt: f32) {
        self.bloom = (self.bloom - spread.recovery * dt).max(0.0);
    }

    /// Accumulated bloom in degrees.
    pub fn bloom(&self) -> f32 {
        self.bloom
    }
}

/// Aim offset produced by recoil, applied on top of the player's view.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RecoilState {
    /// Accumulated (pitch, yaw) offset in degrees.
    offset: [f32; 2],
    /// Offset that will remain after recovery.
    settle: [f32; 2],
    shot: usize,
    quiet_ticks: u32,
}

impl RecoilState {
    /// Kick for one shot; returns the (pitch, yaw) degrees added this shot.
    pub fn fire(
        &mut self,
        recoil: &Recoil,
        posture: Posture,
        aiming: bool,
        rng: &mut Rng,
    ) -> [f32; 2] {
        let base = recoil.pattern[self.shot.min(recoil.pattern.len() - 1)];
        let scale = posture.recoil_scale() * if aiming { recoil.aim_scale } else { 1.0 };
        let kick = [
            (base[0] + rng.signed() * recoil.jitter) * scale,
            (base[1] + rng.signed() * recoil.jitter) * scale,
        ];
        self.offset[0] += kick[0];
        self.offset[1] += kick[1];
        let keep = 1.0 - recoil.return_fraction;
        self.settle = [self.offset[0] * keep, self.offset[1] * keep];
        self.shot += 1;
        self.quiet_ticks = 0;
        kick
    }

    /// Advance one fixed step without a shot.
    pub fn recover(&mut self, recoil: &Recoil, dt: f32) {
        self.quiet_ticks = self.quiet_ticks.saturating_add(1);
        if self.quiet_ticks >= recoil.reset_ticks {
            self.shot = 0;
        }
        let step = recoil.return_speed * dt;
        for axis in 0..2 {
            let delta = self.settle[axis] - self.offset[axis];
            self.offset[axis] += delta.clamp(-step, step);
        }
    }

    /// The player absorbed the residual offset into their own view: the
    /// remaining offset becomes the new zero.
    pub fn absorb(&mut self) -> [f32; 2] {
        let residual = self.offset;
        self.offset = [0.0; 2];
        self.settle = [0.0; 2];
        residual
    }

    /// Current (pitch, yaw) offset in degrees.
    pub fn offset(&self) -> [f32; 2] {
        self.offset
    }

    /// Shots in the current burst.
    pub fn burst(&self) -> usize {
        self.shot
    }
}

/// Scope sway in degrees for a time in seconds. Holding breath reduces it to
/// a tenth for its duration.
pub fn sway(amplitude: f32, seconds: f32, holding_breath: bool) -> [f32; 2] {
    let a = if holding_breath {
        amplitude * 0.1
    } else {
        amplitude
    };
    [
        a * (seconds * 1.3).sin() * 0.6 + a * (seconds * 0.47).sin() * 0.4,
        a * (seconds * 0.9).cos() * 0.7 + a * (seconds * 0.31).sin() * 0.3,
    ]
}

/// Breath hold lasts three seconds, then needs as long to recover.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Breath {
    held: f32,
    exhausted: f32,
}

impl Breath {
    /// Maximum hold duration, seconds.
    pub const HOLD: f32 = 3.0;

    /// Advance one step; returns whether the breath is currently held.
    pub fn step(&mut self, want_hold: bool, dt: f32) -> bool {
        if self.exhausted > 0.0 {
            self.exhausted = (self.exhausted - dt).max(0.0);
            self.held = 0.0;
            return false;
        }
        if want_hold {
            self.held += dt;
            if self.held >= Self::HOLD {
                self.exhausted = Self::HOLD;
                self.held = 0.0;
                return false;
            }
            true
        } else {
            self.held = 0.0;
            false
        }
    }
}

/// Deflect a direction inside a cone of `half_angle_deg`, uniform over the
/// cone's disk.
pub fn deflect(direction: Vec3, half_angle_deg: f32, rng: &mut Rng) -> Vec3 {
    if half_angle_deg <= 0.0 {
        return direction;
    }
    let (yaw, pitch) = angles(direction);
    let radius = half_angle_deg.to_radians() * rng.unit().sqrt();
    let theta = rng.unit() * std::f32::consts::TAU;
    let (s, c) = theta.sin_cos();
    self::direction(yaw + radius * c, pitch + radius * s)
}

/// Combine a view direction with a recoil offset in degrees.
pub fn with_offset(direction: Vec3, offset: [f32; 2]) -> Vec3 {
    let (yaw, pitch) = angles(direction);
    self::direction(
        // A positive yaw turns left, so a kick to the right lowers it.
        yaw - offset[1].to_radians(),
        (pitch + offset[0].to_radians()).clamp(-1.55, 1.55),
    )
}

/// One straight fixed-step piece of a projectile path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// Start of the step.
    pub from: Vec3,
    /// End of the step.
    pub to: Vec3,
}

/// A projectile in flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Projectile {
    /// Current position.
    pub position: Vec3,
    /// Current velocity, m/s.
    pub velocity: Vec3,
    /// Muzzle position, for distance falloff.
    pub origin: Vec3,
    /// Path length flown so far.
    pub travelled: f32,
    /// Maximum path length.
    pub range: f32,
    /// Damage multiplier retained after penetrations.
    pub retained: f32,
    /// Obstacles already passed.
    pub penetrations: u8,
}

impl Projectile {
    /// Launch from a muzzle along a direction.
    pub fn launch(origin: Vec3, direction: Vec3, speed: f32, range: f32) -> Option<Self> {
        let d = normalized(direction)?;
        (speed > 0.0 && speed.is_finite() && range > 0.0).then(|| Self {
            position: origin,
            velocity: scale(d, speed),
            origin,
            travelled: 0.0,
            range,
            retained: 1.0,
            penetrations: 0,
        })
    }

    /// Advance one step with gravity; `None` once the range is exhausted.
    pub fn advance(&mut self, dt: f32) -> Option<Segment> {
        if self.travelled >= self.range {
            return None;
        }
        let from = self.position;
        let velocity = add(self.velocity, [0.0, -GRAVITY * dt, 0.0]);
        let mut step = scale(add(self.velocity, velocity), 0.5 * dt);
        let mut distance = length(step);
        let left = self.range - self.travelled;
        if distance > left {
            step = scale(step, left / distance);
            distance = left;
        }
        self.velocity = velocity;
        self.position = add(from, step);
        self.travelled += distance;
        Some(Segment {
            from,
            to: self.position,
        })
    }

    /// Distance from the muzzle along the path so far plus a partial step.
    pub fn distance_at(&self, segment: &Segment, fraction: f32) -> f32 {
        let piece = length([
            segment.to[0] - segment.from[0],
            segment.to[1] - segment.from[1],
            segment.to[2] - segment.from[2],
        ]);
        self.travelled - piece * (1.0 - fraction.clamp(0.0, 1.0))
    }

    /// Resolve contact with an obstacle surface. On penetration the
    /// projectile continues just behind the hit point.
    pub fn strike(&mut self, point: Vec3, material: &Material) -> Strike {
        if let Some(retained) = material.penetration
            && self.penetrations < MAX_PENETRATIONS
        {
            self.penetrations += 1;
            self.retained *= retained;
            let ahead = normalized(self.velocity).unwrap_or([0.0, 0.0, 1.0]);
            self.position = add(point, scale(ahead, material.thickness + 0.01));
            self.velocity = scale(self.velocity, retained.sqrt());
            Strike::Penetrated
        } else {
            self.position = point;
            self.travelled = self.range;
            Strike::Stopped
        }
    }
}

/// Outcome of a projectile meeting a surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strike {
    /// The surface stopped the projectile.
    Stopped,
    /// The projectile passed through with reduced damage.
    Penetrated,
}

/// Visual response of a surface to a hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Effect {
    /// Grey dust and chips (concrete, plaster, asphalt).
    Dust,
    /// Reddish dust (brick).
    BrickDust,
    /// Sparks (metal only).
    Sparks,
    /// Splinters (wood).
    Splinters,
    /// Light shards without sparks (plastic).
    Shards,
    /// Cracks starting at the impact point (glass).
    Cracks,
    /// Small soil fountain (earth, sand, grass).
    Soil,
    /// Snow puff.
    Snow,
    /// Water splash.
    Splash,
    /// Restrained hit on a character or dummy.
    Flesh,
}

/// Material response used by bullets, footsteps, tyres and impacts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Damage retained after passing through; `None` stops projectiles.
    pub penetration: Option<f32>,
    /// Effective thickness used to place the exit point, m.
    pub thickness: f32,
    /// Visual response.
    pub effect: Effect,
    /// Chance of an audible ricochet, 0..=1.
    pub ricochet: f32,
    /// Decal lifetime, seconds.
    pub decal_seconds: f32,
}
