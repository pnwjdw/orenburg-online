//! Authoritative vehicle damage (§8). There is no single "vehicle health":
//! parts, glass, lights, tyres, suspension, engine and radiator each keep
//! their own state. Collisions are measured from the body's change of
//! velocity in one fixed step, which is deterministic and needs no contact
//! callbacks; bullets report their exact hit point. Damage changes power,
//! grip and steering, and is published to clients as reliable events.
use crate::{Outputs, SimError, vehicle_chassis, vehicle_world};
use avian3d::prelude::{LinearVelocity, PhysicsSystems, Position, Rotation};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use oren_shared::{
    DAMAGE_GLASS, DAMAGE_PARTS, GameEvent, MAX_DENTS, NetId, ServerMessage, VehicleDamageState,
    VehicleDent, VehicleImpactNote,
};
use serde::Deserialize;

/// Fixed step length, seconds.
const DT: f32 = 1.0 / 60.0;
/// A body that moved further than this in one step was placed, not hit.
const TELEPORT_M: f32 = 3.0;
/// Fewest ticks between two published states of one vehicle.
const PUBLISH_EVERY_TICKS: u64 = 6;
/// Damage events allowed per step beyond the weapons' reserved room.
const MAX_DAMAGE_EVENTS_PER_STEP: usize = 4;

/// Part slots in wire order (see `oren_shared::DAMAGE_PARTS`).
const DOOR_FL: usize = 0;
const DOOR_FR: usize = 1;
const DOOR_RL: usize = 2;
const DOOR_RR: usize = 3;
const HOOD: usize = 4;
const TRUNK: usize = 5;
const BUMPER_FRONT: usize = 6;
const BUMPER_REAR: usize = 7;
/// Window slots.
const WINDSCREEN: usize = 0;
const REAR_WINDOW: usize = 1;
const LEFT_WINDOWS: usize = 2;
const RIGHT_WINDOWS: usize = 3;

/// Validated damage rules from `data/vehicle-damage.ron`.
#[derive(Clone, Copy, Debug, Deserialize, Resource)]
#[serde(deny_unknown_fields)]
pub(crate) struct DamageRules {
    version: u16,
    min_impact: f32,
    dent_from: f32,
    dent_depth_per_mps: f32,
    dent_max_depth: f32,
    dent_radius: f32,
    part_loss_per_mps: f32,
    part_hanging: f32,
    engine_from: f32,
    engine_loss_per_mps: f32,
    radiator_loss_per_mps: f32,
    light_break: f32,
    glass_crack: f32,
    glass_break: f32,
    bend_from: f32,
    pull_per_mps_mrad: f32,
    pull_max_mrad: i16,
    tire_burst: f32,
    engine_smoke: u16,
    engine_dead: u16,
    punctured_grip: f32,
    bullet_engine_per_damage: f32,
    bullet_glass_loss: f32,
    bullet_wheel_radius: f32,
}

impl DamageRules {
    pub(crate) fn from_ron(text: &str) -> Result<Self, SimError> {
        let rules: Self =
            ron::from_str(text).map_err(|error| SimError::Definition(error.to_string()))?;
        let positive = [
            rules.min_impact,
            rules.dent_from,
            rules.dent_depth_per_mps,
            rules.dent_max_depth,
            rules.dent_radius,
            rules.part_loss_per_mps,
            rules.part_hanging,
            rules.engine_from,
            rules.engine_loss_per_mps,
            rules.radiator_loss_per_mps,
            rules.light_break,
            rules.glass_crack,
            rules.glass_break,
            rules.bend_from,
            rules.pull_per_mps_mrad,
            rules.tire_burst,
            rules.punctured_grip,
            rules.bullet_engine_per_damage,
            rules.bullet_glass_loss,
            rules.bullet_wheel_radius,
        ];
        let valid = rules.version == 1
            && positive
                .iter()
                .all(|value| value.is_finite() && *value > 0.0)
            && rules.dent_max_depth <= 0.5
            && rules.dent_radius <= 2.0
            && rules.part_hanging < 100.0
            && rules.glass_crack < rules.glass_break
            && (1..=200).contains(&rules.pull_max_mrad)
            && rules.engine_dead < rules.engine_smoke
            && rules.engine_smoke <= 1000
            && rules.punctured_grip <= 1.0;
        if valid {
            Ok(rules)
        } else {
            Err(SimError::Definition("правила повреждений машин".into()))
        }
    }

    pub(crate) fn bundled() -> Result<Self, SimError> {
        Self::from_ron(include_str!("../../../data/vehicle-damage.ron"))
    }
}

/// Struck face of the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Face {
    Front,
    Rear,
    Left,
    Right,
}

/// Damage of one vehicle body.
#[derive(Component, Clone, Debug)]
pub(crate) struct VehicleDamage {
    engine: f32,
    radiator: f32,
    parts: [f32; DAMAGE_PARTS],
    glass: [f32; DAMAGE_GLASS],
    lights: u8,
    tires: u8,
    pull_mrad: f32,
    dents: Vec<VehicleDent>,
    revision: u32,
    impact: Option<VehicleImpactNote>,
    size: Vec3,
    centre: Vec3,
    mounts: [Vec3; 4],
    last_velocity: Option<Vec3>,
    last_position: Option<Vec3>,
    dirty: bool,
    last_sent: Option<u64>,
}

impl VehicleDamage {
    /// A factory-fresh body with the chassis collider and wheel mounts.
    pub(crate) fn new(size: Vec3, centre: Vec3, mounts: [Vec3; 4]) -> Self {
        Self {
            engine: 1000.0,
            radiator: 100.0,
            parts: [100.0; DAMAGE_PARTS],
            glass: [100.0; DAMAGE_GLASS],
            lights: 0,
            tires: 0,
            pull_mrad: 0.0,
            dents: Vec::new(),
            revision: 0,
            impact: None,
            size,
            centre,
            mounts,
            last_velocity: None,
            last_position: None,
            dirty: false,
            last_sent: None,
        }
    }

    /// Restore everything (`/fix`), keeping the body's geometry.
    pub(crate) fn repair(&mut self) {
        let fresh = Self::new(self.size, self.centre, self.mounts);
        *self = Self {
            revision: self.revision.wrapping_add(1),
            dirty: true,
            last_velocity: self.last_velocity,
            last_position: self.last_position,
            last_sent: self.last_sent,
            ..fresh
        };
    }

    /// Take over a saved damage state (dents, glass, lights, tyres, engine).
    pub(crate) fn restore(&mut self, saved: &VehicleDamageState) {
        self.repair();
        self.engine = f32::from(saved.engine.min(1000));
        self.radiator = f32::from(saved.radiator.min(100));
        self.parts = saved.parts.map(|value| f32::from(value.min(100)));
        self.glass = saved.glass.map(|value| f32::from(value.min(100)));
        self.lights = saved.lights & 0x0f;
        self.tires = saved.tires;
        self.pull_mrad = f32::from(saved.pull_mrad.clamp(-200, 200));
        self.dents = saved.dents.iter().take(MAX_DENTS).cloned().collect();
        self.impact = None;
    }

    /// The engine is too damaged to run.
    pub(crate) fn engine_dead(&self, rules: &DamageRules) -> bool {
        self.engine < f32::from(rules.engine_dead)
    }

    /// Share of engine power left.
    pub(crate) fn power_share(&self, rules: &DamageRules) -> f32 {
        let smoke = f32::from(rules.engine_smoke);
        let engine = if self.engine < smoke {
            0.45 + 0.55 * (self.engine / smoke).clamp(0.0, 1.0)
        } else {
            1.0
        };
        // An overheating engine with a broken radiator loses more.
        let cooling = if self.radiator < 30.0 { 0.8 } else { 1.0 };
        engine * cooling
    }

    fn face_point(&self, face: Face, lateral: f32) -> Vec3 {
        let half = self.size * 0.5;
        let y = self.centre.y - 0.1 * self.size.y;
        match face {
            Face::Front => Vec3::new(self.centre.x + lateral * half.x, y, self.centre.z - half.z),
            Face::Rear => Vec3::new(self.centre.x + lateral * half.x, y, self.centre.z + half.z),
            Face::Left => Vec3::new(self.centre.x - half.x, y, self.centre.z + lateral * half.z),
            Face::Right => Vec3::new(self.centre.x + half.x, y, self.centre.z + lateral * half.z),
        }
    }

    fn add_dent(&mut self, point: Vec3, inward: Vec3, depth: f32, radius: f32, max: f32) {
        if let Some(near) = self
            .dents
            .iter_mut()
            .find(|dent| Vec3::from_array(dent.point).distance(point) < radius * 0.5)
        {
            near.depth = (near.depth.max(depth) + depth * 0.5).min(max);
            return;
        }
        if self.dents.len() == MAX_DENTS
            && let Some(shallowest) = self
                .dents
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.depth.total_cmp(&b.1.depth))
                .map(|(index, _)| index)
        {
            self.dents.swap_remove(shallowest);
        }
        self.dents.push(VehicleDent {
            point: point.to_array(),
            direction: inward.normalize_or(Vec3::NEG_Z).to_array(),
            depth: depth.min(max),
            radius,
        });
    }

    fn wound_part(&mut self, part: usize, loss: f32) -> bool {
        let before = self.parts[part];
        self.parts[part] = (before - loss).max(0.0);
        before > 0.0 && self.parts[part] == 0.0
    }

    fn wound_glass(&mut self, pane: usize, loss: f32) -> bool {
        let before = self.glass[pane];
        self.glass[pane] = (before - loss).max(0.0);
        before > 0.0 && self.glass[pane] == 0.0
    }

    fn nearest_wheel(&self, point: Vec3, side: Option<Face>) -> Option<usize> {
        self.mounts
            .iter()
            .enumerate()
            .filter(|(index, _)| match side {
                Some(Face::Left) => index % 2 == 0,
                Some(Face::Right) => index % 2 == 1,
                _ => true,
            })
            .min_by(|a, b| {
                a.1.with_y(0.0)
                    .distance(point.with_y(0.0))
                    .total_cmp(&b.1.with_y(0.0).distance(point.with_y(0.0)))
            })
            .map(|(index, _)| index)
    }

    /// A collision of `severity` m/s on `face`; `lateral` in -1..=1 along the
    /// face (left/front negative). Returns whether anything changed.
    pub(crate) fn collide(
        &mut self,
        rules: &DamageRules,
        face: Face,
        lateral: f32,
        severity: f32,
    ) -> bool {
        let excess = severity - rules.min_impact;
        if !severity.is_finite() || excess <= 0.0 {
            return false;
        }
        let lateral = lateral.clamp(-1.0, 1.0);
        let point = self.face_point(face, lateral);
        let inward = (self.centre.with_y(point.y) - point).normalize_or(Vec3::Z);
        let mut note = VehicleImpactNote {
            point: point.to_array(),
            severity: severity.min(200.0),
            glass_broke: false,
            tire_burst: false,
            part_detached: false,
            bullet: false,
        };
        if severity >= rules.dent_from {
            self.add_dent(
                point,
                inward,
                rules.dent_depth_per_mps * severity,
                rules.dent_radius,
                rules.dent_max_depth,
            );
        }
        let loss = rules.part_loss_per_mps * excess;
        let (primary, secondary) = match face {
            Face::Front => (BUMPER_FRONT, HOOD),
            Face::Rear => (BUMPER_REAR, TRUNK),
            Face::Left if lateral < 0.0 => (DOOR_FL, DOOR_RL),
            Face::Left => (DOOR_RL, DOOR_FL),
            Face::Right if lateral < 0.0 => (DOOR_FR, DOOR_RR),
            Face::Right => (DOOR_RR, DOOR_FR),
        };
        note.part_detached |= self.wound_part(primary, loss);
        note.part_detached |= self.wound_part(secondary, loss * 0.5);
        if face == Face::Front && severity > rules.engine_from {
            self.engine =
                (self.engine - rules.engine_loss_per_mps * (severity - rules.engine_from)).max(0.0);
            self.radiator = (self.radiator
                - rules.radiator_loss_per_mps * (severity - rules.min_impact))
                .max(0.0);
        }
        if severity >= rules.light_break && matches!(face, Face::Front | Face::Rear) {
            let base = if face == Face::Front { 0 } else { 2 };
            if lateral < 0.35 {
                self.lights |= 1 << base;
            }
            if lateral > -0.35 {
                self.lights |= 1 << (base + 1);
            }
        }
        if severity >= rules.glass_crack {
            let pane = match face {
                Face::Front => WINDSCREEN,
                Face::Rear => REAR_WINDOW,
                Face::Left => LEFT_WINDOWS,
                Face::Right => RIGHT_WINDOWS,
            };
            let loss = if severity >= rules.glass_break {
                100.0
            } else {
                40.0
            };
            note.glass_broke |= self.wound_glass(pane, loss);
        }
        if matches!(face, Face::Left | Face::Right) && severity >= rules.bend_from {
            let sign = if face == Face::Left { 1.0 } else { -1.0 };
            let limit = f32::from(rules.pull_max_mrad);
            self.pull_mrad = (self.pull_mrad
                + sign * rules.pull_per_mps_mrad * (severity - rules.bend_from))
                .clamp(-limit, limit);
            if severity >= rules.tire_burst
                && let Some(wheel) = self.nearest_wheel(point, Some(face))
                && self.tires & (1 << wheel) == 0
            {
                self.tires |= 1 << wheel;
                note.tire_burst = true;
            }
        }
        self.impact = Some(note);
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// A bullet of `damage` struck the body at a root-local point.
    pub(crate) fn shot(&mut self, rules: &DamageRules, local: Vec3, damage: f32) -> bool {
        if !local.is_finite() || !damage.is_finite() || damage <= 0.0 {
            return false;
        }
        let half = self.size * 0.5;
        let relative = (local - self.centre) / half.max(Vec3::splat(0.05));
        let beltline = self.centre.y + 0.15 * self.size.y;
        let mut note = VehicleImpactNote {
            point: local.to_array(),
            severity: 0.0,
            glass_broke: false,
            tire_burst: false,
            part_detached: false,
            bullet: true,
        };
        // Tyres: a bullet near a wheel bursts it. From the side the tyre is
        // the wheel's outer face at the body edge, not its centre.
        let outer_face = |mount: Vec3| {
            Vec3::new(
                mount.x.signum() * (self.centre.x.abs() + half.x).max(mount.x.abs()),
                mount.y,
                mount.z,
            )
        };
        if let Some(wheel) = self.nearest_wheel(local, None)
            && (self.mounts[wheel].with_y(0.0).distance(local.with_y(0.0))
                < rules.bullet_wheel_radius
                || outer_face(self.mounts[wheel]).distance(local) < rules.bullet_wheel_radius)
            && local.y < self.mounts[wheel].y + 0.1
        {
            if self.tires & (1 << wheel) == 0 {
                self.tires |= 1 << wheel;
                note.tire_burst = true;
            }
        } else if local.y > beltline {
            // Glass above the beltline, on the face the bullet came through.
            let pane = if relative.z.abs() >= relative.x.abs() {
                if relative.z < 0.0 {
                    WINDSCREEN
                } else {
                    REAR_WINDOW
                }
            } else if relative.x < 0.0 {
                LEFT_WINDOWS
            } else {
                RIGHT_WINDOWS
            };
            note.glass_broke = self.wound_glass(pane, rules.bullet_glass_loss);
        } else {
            // Lights at the low corners of the front and rear faces.
            if relative.z.abs() > 0.8 && relative.x.abs() > 0.45 {
                let base = if relative.z < 0.0 { 0 } else { 2 };
                let bit = base + usize::from(relative.x > 0.0);
                self.lights |= 1 << bit;
            }
            // The engine bay is the front third.
            if relative.z < -0.33 {
                self.engine = (self.engine - damage * rules.bullet_engine_per_damage).max(0.0);
                self.radiator = (self.radiator - damage * 0.5).max(0.0);
            }
        }
        self.impact = Some(note);
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// The replicated state.
    pub(crate) fn state(&self, vehicle: NetId) -> VehicleDamageState {
        let byte = |value: f32| value.round().clamp(0.0, 100.0) as u8;
        VehicleDamageState {
            vehicle,
            revision: self.revision,
            engine: self.engine.round().clamp(0.0, 1000.0) as u16,
            radiator: byte(self.radiator),
            parts: self.parts.map(byte),
            glass: self.glass.map(byte),
            lights: self.lights & 0x0f,
            tires: self.tires,
            pull_mrad: self.pull_mrad.round().clamp(-200.0, 200.0) as i16,
            dents: self.dents.clone(),
            impact: self.impact,
        }
    }
}

/// Classify a change of velocity (world) of a body with `rotation` into the
/// struck face, the position along it (-1..=1) and its severity (m/s).
pub(crate) fn classify(rotation: Quat, change: Vec3) -> Option<(Face, f32, f32)> {
    let horizontal = change.with_y(0.0);
    let severity = horizontal.length();
    if !severity.is_finite() || severity < 1e-3 {
        return None;
    }
    // The body is pushed away from the struck face.
    let local = rotation.inverse() * horizontal / severity;
    let face = if local.z.abs() >= local.x.abs() {
        // Forward is -Z: a push towards +Z means a frontal impact.
        if local.z > 0.0 {
            Face::Front
        } else {
            Face::Rear
        }
    } else if local.x > 0.0 {
        Face::Left
    } else {
        Face::Right
    };
    let lateral = match face {
        Face::Front | Face::Rear => -local.x,
        Face::Left | Face::Right => -local.z,
    };
    Some((face, lateral, severity))
}

/// Install the rules and systems around the physics step.
pub(crate) fn install(app: &mut bevy_app::App, rules: DamageRules) {
    app.insert_resource(rules).add_systems(
        bevy_app::FixedUpdate,
        (
            apply_effects.before(PhysicsSystems::First),
            (detect_impacts, publish)
                .chain()
                .after(PhysicsSystems::Last),
        ),
    );
}

/// Damage changes power, stalls a dead engine, grips and steering.
fn apply_effects(world: &mut World) {
    let Some(rules) = world.get_resource::<DamageRules>().copied() else {
        return;
    };
    let bodies: Vec<(Entity, f32, bool, f32, u8)> = world
        .query::<(Entity, &VehicleDamage)>()
        .iter(world)
        .map(|(entity, damage)| {
            (
                entity,
                damage.power_share(&rules),
                damage.engine_dead(&rules),
                damage.pull_mrad / 1000.0,
                damage.tires,
            )
        })
        .collect();
    for (entity, power, dead, pull, tires) in bodies {
        let mut stall = false;
        if let Some(mut powertrain) = world.get_mut::<vehicle_chassis::Powertrain>(entity) {
            powertrain.damage_power = power;
            stall = dead && !powertrain.damage_dead;
            powertrain.damage_dead = dead;
            powertrain.damage_pull = pull;
        }
        if let Some(mut wheels) = world.get_mut::<vehicle_chassis::RollingWheels>(entity) {
            for (index, scale) in wheels.grip_scale.iter_mut().enumerate() {
                *scale = if tires & (1 << index) != 0 {
                    rules.punctured_grip
                } else {
                    1.0
                };
            }
        }
        if stall {
            vehicle_world::stall_engine(world, entity);
        }
    }
}

/// Measure every body's change of velocity over the step just simulated.
fn detect_impacts(world: &mut World) {
    let Some(rules) = world.get_resource::<DamageRules>().copied() else {
        return;
    };
    for (mut damage, velocity, position, rotation) in world
        .query::<(&mut VehicleDamage, &LinearVelocity, &Position, &Rotation)>()
        .iter_mut(world)
    {
        let previous = damage.last_velocity.replace(velocity.0);
        let moved = damage
            .last_position
            .replace(position.0)
            .map_or(f32::INFINITY, |last| last.distance(position.0));
        let Some(previous) = previous else {
            continue;
        };
        if moved > TELEPORT_M {
            continue;
        }
        // Gravity is vertical; the horizontal change is what a body or wall did.
        let change = velocity.0 - previous - Vec3::NEG_Y * 9.81 * DT;
        if let Some((face, lateral, severity)) = classify(rotation.0, change) {
            damage.collide(&rules, face, lateral, severity);
        }
    }
}

/// Send changed states within the reliable budget, at most every few ticks.
fn publish(world: &mut World) {
    let tick = world.resource::<oren_env::Environment>().tick();
    let room = crate::weapon_combat::room(world)
        .saturating_sub(crate::weapon_combat::MAX_WEAPON_EVENTS_PER_STEP)
        .min(MAX_DAMAGE_EVENTS_PER_STEP);
    if room == 0 {
        return;
    }
    let mut ready = Vec::new();
    for (entity, damage) in world.query::<(Entity, &VehicleDamage)>().iter(world) {
        if damage.dirty
            && damage
                .last_sent
                .is_none_or(|sent| tick.saturating_sub(sent) >= PUBLISH_EVERY_TICKS)
        {
            ready.push(entity);
        }
    }
    let mut sent = 0;
    for entity in ready {
        if sent == room {
            break;
        }
        let Some(id) = vehicle_world::vehicle_id_of(world, entity) else {
            continue;
        };
        let Some(mut damage) = world.get_mut::<VehicleDamage>(entity) else {
            continue;
        };
        let state = damage.state(id);
        damage.dirty = false;
        damage.last_sent = Some(tick);
        damage.impact = None;
        world
            .resource_mut::<Outputs>()
            .0
            .push_back(ServerMessage::Event(GameEvent::VehicleDamage(state)));
        sent += 1;
    }
}

/// A bullet hit a vehicle body at a world point.
pub(crate) fn bullet(world: &mut World, body: Entity, point: Vec3, damage: f32) {
    let Some(rules) = world.get_resource::<DamageRules>().copied() else {
        return;
    };
    let (Some(position), Some(rotation)) = (
        world.get::<Position>(body).map(|p| p.0),
        world.get::<Rotation>(body).map(|r| r.0),
    ) else {
        return;
    };
    if let Some(mut state) = world.get_mut::<VehicleDamage>(body) {
        state.shot(&rules, rotation.inverse() * (point - position), damage);
    }
}

/// The engine of this body can no longer run.
pub(crate) fn engine_dead(world: &World, body: Entity) -> bool {
    let Some(rules) = world.get_resource::<DamageRules>() else {
        return false;
    };
    world
        .get::<VehicleDamage>(body)
        .is_some_and(|damage| damage.engine_dead(rules))
}

/// `/fix`: restore the vehicle the player sits in, or the nearest one.
pub(crate) fn fix(
    world: &mut World,
    command: &oren_chat::sim::ParsedCommand,
) -> Result<String, SimError> {
    let _ = command;
    let body = vehicle_world::vehicle_for_repair(world)
        .ok_or_else(|| SimError::Gameplay("Рядом нет машины".into()))?;
    let mut damage = world
        .get_mut::<VehicleDamage>(body)
        .ok_or(SimError::Invariant("vehicle damage"))?;
    damage.repair();
    crate::vehicle_world::service::clean_body(world, body);
    Ok("Машина восстановлена".into())
}
