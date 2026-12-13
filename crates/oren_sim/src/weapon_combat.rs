//! Authoritative shooting: aiming state machine, fire timing, projectile
//! flight in fixed segments, hit zones, material response and training dummies.
//!
//! Presentation never decides anything here: the client receives
//! [`WeaponEvent`]s and replays them as animation, sound and effects.

use crate::{
    AuthoritativePlayer, CoreFault, Outputs, Session, SimError,
    map_collision::MapTerrain,
    weapon_inventory::{PlayerInventory, StartingCatalog},
};
use avian3d::prelude::{Collider, Position, Rotation, Sensor, SpatialQuery, SpatialQueryFilter};
use bevy_ecs::{prelude::*, system::SystemState};
use bevy_math::{Dir3, Vec3};
use oren_characters::sim::CharacterMotor;
use oren_chat::sim::ParsedCommand;
use oren_env::{ClockFault, Environment};
use oren_mapgen::material::MapMaterial;
use oren_shared::{
    DummyState, GameEvent, HitEvent, HitZone, ImpactEffect, ImpactEvent, MAX_DUMMIES, NetId,
    ServerMessage, ShotEvent, WeaponEvent, WeaponState,
};
use oren_weapons::{
    Control, Event, Input, MaterialCatalog,
    aim_control::{AimControl, Intent, Mode, MotionRules, Sample},
    ballistics::{
        self as b, Breath, Effect, Posture, Projectile, RecoilState, Rng, SpreadState, Strike,
        Vitals, Zone, ZoneScale,
    },
};
use std::sync::Arc;

const DT: f32 = 1.0 / oren_shared::SIMULATION_HZ as f32;
/// Reliable weapon events one fixed step may add.
pub(crate) const MAX_WEAPON_EVENTS_PER_STEP: usize = 24;
/// Gap kept between a blocked muzzle and the obstacle in front of it, metres.
const MUZZLE_CLEARANCE: f32 = 0.03;
/// Share of the way from running to sprinting speed above which a shot waits.
const SPRINT_FIRE_SHARE: f32 = 0.5;
/// Sprint stays suppressed this many ticks after the trigger (0.5 s).
const SPRINT_BLOCK_TICKS: u32 = 30;
const MAX_FLIGHTS: usize = 256;
const DUMMY_HEIGHT: f32 = 1.8;
const DUMMY_RADIUS: f32 = 0.30;
const DUMMY_RESPAWN_TICKS: u64 = 180;
const EYE_ABOVE_CENTER: f32 = 0.72;
const CROUCH_EYE_ABOVE_CENTER: f32 = 0.42;

/// Validated material catalog shared with footsteps and tyres.
#[derive(Clone, Resource)]
pub(crate) struct Materials(Arc<MaterialCatalog>);

impl std::fmt::Debug for Materials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Materials")
            .field("count", &self.0.len())
            .finish()
    }
}

impl Materials {
    pub(crate) fn from_ron(text: &str) -> Result<Self, SimError> {
        MaterialCatalog::from_ron(text)
            .map(|catalog| Self(Arc::new(catalog)))
            .map_err(|error| SimError::Definition(error.to_string()))
    }

    pub(crate) fn bundled() -> Result<Self, SimError> {
        Self::from_ron(include_str!("../../../data/materials.ron"))
    }
}

/// Per-player aiming, spread, recoil and breath state.
pub(crate) struct CombatState {
    rules: MotionRules,
    aim: Option<AimControl>,
    spread: SpreadState,
    recoil: RecoilState,
    breath: Breath,
    shots: u32,
    last_state: Option<WeaponState>,
    /// Ticks left in which sprint is suppressed after the trigger.
    sprint_block: u32,
    /// Weapon-local tick: advances only on steps the weapons really run, so
    /// holstered seats and paused peers never leave a gap in the sequence.
    weapon_tick: u64,
}

impl CombatState {
    pub(crate) fn new(rules: MotionRules) -> Self {
        Self {
            rules,
            aim: AimControl::new(rules).ok(),
            spread: SpreadState::default(),
            recoil: RecoilState::default(),
            breath: Breath::default(),
            shots: 0,
            last_state: None,
            weapon_tick: 0,
            sprint_block: 0,
        }
    }
}

struct Flight {
    projectile: Projectile,
    shooter: NetId,
    shooter_entity: Entity,
    damage: f32,
    range: f32,
    zones: ZoneScale,
}

struct Dummy {
    id: NetId,
    feet: Vec3,
    yaw: f32,
    vitals: Vitals,
    down_since: Option<u64>,
}

/// Projectiles in flight and training dummies.
#[derive(Default, Resource)]
pub(crate) struct Combat {
    flights: Vec<Flight>,
    dummies: Vec<Dummy>,
    dummies_changed: bool,
}

/// Install the combat resources and the fixed-step system.
/// Reliable slots left for weapon presentation in the current step.
#[derive(Default, Resource)]
struct WeaponRoom(usize);

/// Reliable slots left in the current step (weapons take theirs first).
pub(crate) fn room(world: &World) -> usize {
    world.get_resource::<WeaponRoom>().map_or(0, |room| room.0)
}

/// Publish the reliable room left for weapons before the fixed schedule runs.
pub(crate) fn set_room(world: &mut World, room: usize) {
    world.insert_resource(WeaponRoom(room));
}

pub(crate) fn install(app: &mut bevy_app::App, materials: Materials) {
    app.insert_resource(materials)
        .init_resource::<Combat>()
        .init_resource::<WeaponRoom>()
        .add_systems(
            bevy_app::FixedUpdate,
            step.after(crate::vehicle_chassis::advance_road_weather)
                .before(avian3d::prelude::PhysicsSystems::First),
        );
}

fn posture(snapshot: &oren_shared::PlayerSnapshot) -> Posture {
    let speed = Vec3::from_array(snapshot.velocity).with_y(0.0).length();
    if !snapshot.grounded {
        Posture::Airborne
    } else if snapshot.crouched {
        Posture::Crouching
    } else if speed > 0.6 {
        Posture::Moving
    } else {
        Posture::Standing
    }
}

fn effect(effect: Effect) -> ImpactEffect {
    match effect {
        Effect::Dust => ImpactEffect::Dust,
        Effect::BrickDust => ImpactEffect::BrickDust,
        Effect::Sparks => ImpactEffect::Sparks,
        Effect::Splinters => ImpactEffect::Splinters,
        Effect::Shards => ImpactEffect::Shards,
        Effect::Cracks => ImpactEffect::Cracks,
        Effect::Soil => ImpactEffect::Soil,
        Effect::Snow => ImpactEffect::Snow,
        Effect::Splash => ImpactEffect::Splash,
        Effect::Flesh => ImpactEffect::Flesh,
    }
}

fn zone(zone: Zone) -> HitZone {
    match zone {
        Zone::Head => HitZone::Head,
        Zone::Torso => HitZone::Torso,
        Zone::Limb => HitZone::Limb,
    }
}

fn weapon_event(outputs: &mut Vec<WeaponEvent>, event: WeaponEvent) {
    if outputs.len() < MAX_WEAPON_EVENTS_PER_STEP {
        outputs.push(event);
    }
}

/// Bullet material of an authored map triangle. Facades answer as plaster
/// (the common Orenburg finish), curbs and wall faces of paving as concrete.
pub(crate) fn map_bullet_material(face: Option<MapMaterial>, upward: bool) -> &'static str {
    match face {
        Some(MapMaterial::Road | MapMaterial::RoadMarking) if upward => "asphalt",
        Some(MapMaterial::Sidewalk) if upward => "tile",
        Some(MapMaterial::Road | MapMaterial::RoadMarking | MapMaterial::Sidewalk) => "concrete",
        Some(MapMaterial::Green) => "grass",
        Some(MapMaterial::Water) => "water",
        Some(MapMaterial::Rail) => "gravel",
        Some(MapMaterial::BuildingWall) => "plaster",
        Some(MapMaterial::BuildingRoof) => "metal_sheet",
        Some(MapMaterial::Terrain) => "dirt",
        None if upward => "dirt",
        None => "concrete",
    }
}

/// Material identifier of a world collider at a hit.
fn material_of<'a>(
    world: &World,
    catalog: &'a MaterialCatalog,
    entity: Entity,
    origin: Vec3,
    direction: Vec3,
    distance: f32,
    normal: Vec3,
) -> &'a str {
    let upward = normal.y > 0.6;
    if crate::vehicle_world::is_vehicle_body(world, entity) {
        return "car_body";
    }
    if world
        .get::<crate::map_collision::MapTrunks>(entity)
        .is_some()
    {
        return "wood";
    }
    if let Some(terrain) = world.get::<MapTerrain>(entity) {
        let (Some(collider), Some(position), Some(rotation)) = (
            world.get::<Collider>(entity),
            world.get::<Position>(entity),
            world.get::<Rotation>(entity),
        ) else {
            return if upward { "dirt" } else { "concrete" };
        };
        let face = terrain.face_material(collider, position, rotation, origin, direction, distance);
        return map_bullet_material(face, upward);
    }
    if world.get::<crate::arena::ArenaBody>(entity).is_some() {
        // Bound bodies answer with their drawn material (the red wall is brick).
        if let Some(material) =
            crate::arena::body_name(world, entity).and_then(|name| catalog.arena(name))
        {
            return material;
        }
        return if upward { "asphalt" } else { "concrete" };
    }
    "concrete"
}

struct WorldHit {
    entity: Entity,
    distance: f32,
    normal: Vec3,
}

fn cast(
    world: &World,
    spatial: &SpatialQuery,
    exclude: Entity,
    from: Vec3,
    to: Vec3,
) -> Option<WorldHit> {
    let delta = to - from;
    let length = delta.length();
    let direction = Dir3::new(delta).ok()?;
    let filter = SpatialQueryFilter::from_excluded_entities([exclude]);
    let solid = |entity: Entity| {
        world.get::<Sensor>(entity).is_none() && world.get::<AuthoritativePlayer>(entity).is_none()
    };
    spatial
        .cast_ray_predicate(from, direction, length, true, &filter, &solid)
        .map(|hit| WorldHit {
            entity: hit.entity,
            distance: hit.distance,
            normal: hit.normal,
        })
}

/// Closest intersection of a segment with a vertical capsule; returns the
/// segment fraction and the hit height above the feet.
fn segment_capsule(
    from: Vec3,
    to: Vec3,
    feet: Vec3,
    height: f32,
    radius: f32,
) -> Option<(f32, f32)> {
    let delta = to - from;
    let steps = ((delta.length() / 0.05).ceil() as usize).clamp(1, 4096);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let p = from + delta * t;
        let y = (p.y - feet.y).clamp(radius, height - radius);
        let axis = Vec3::new(feet.x, feet.y + y, feet.z);
        if p.distance(axis) <= radius && (feet.y..=feet.y + height).contains(&p.y) {
            return Some((t, p.y - feet.y));
        }
    }
    None
}

#[allow(
    clippy::too_many_lines,
    reason = "one fixed-step pass keeps aim, fire, flight and hit ordering explicit"
)]
fn step(world: &mut World, spatial: &mut SystemState<SpatialQuery<'static, 'static>>) {
    if world.resource::<Session>().closing
        || world.resource::<CoreFault>().0.is_some()
        || world.resource::<ClockFault>().error().is_some()
    {
        return;
    }
    if world.resource::<WeaponRoom>().0 < MAX_WEAPON_EVENTS_PER_STEP {
        // A blocked peer pauses weapons: no shot happens without its event.
        return;
    }
    let tick = world.resource::<Environment>().tick();
    let mut events = Vec::new();
    if let Some(entity) = world.resource::<Session>().player
        && let Err(error) = player_step(world, spatial, entity, tick, &mut events)
    {
        world.resource_mut::<CoreFault>().0 = Some(error);
        return;
    }
    world.resource_scope(|world, mut combat: Mut<Combat>| {
        fly(world, spatial, &mut combat, tick, &mut events);
        let mut respawned = false;
        for dummy in &mut combat.dummies {
            if dummy
                .down_since
                .is_some_and(|since| tick.saturating_sub(since) >= DUMMY_RESPAWN_TICKS)
            {
                dummy.down_since = None;
                dummy.vitals = Vitals::default();
                respawned = true;
            }
        }
        combat.dummies_changed |= respawned;
        if combat.dummies_changed {
            combat.dummies_changed = false;
            events.push(WeaponEvent::Dummies(dummy_states(&combat)));
        }
    });
    let mut outputs = world.resource_mut::<Outputs>();
    for event in events {
        outputs
            .0
            .push_back(ServerMessage::Event(GameEvent::Weapon(event)));
    }
}

fn dummy_states(combat: &Combat) -> Vec<DummyState> {
    combat
        .dummies
        .iter()
        .map(|dummy| DummyState {
            id: dummy.id,
            position: dummy.feet.to_array(),
            yaw: dummy.yaw,
            health: dummy.vitals.health,
            armor: dummy.vitals.armor,
        })
        .collect()
}

#[allow(
    clippy::too_many_lines,
    reason = "selection, reload and fire share one authoritative inventory tick"
)]
fn player_step(
    world: &mut World,
    spatial: &mut SystemState<SpatialQuery<'static, 'static>>,
    entity: Entity,
    tick: u64,
    events: &mut Vec<WeaponEvent>,
) -> Result<(), SimError> {
    let riding = crate::vehicle_world::riding::approaching_or_seated(world, entity);
    let (snapshot, input, pressed) = {
        let player = world
            .get::<AuthoritativePlayer>(entity)
            .ok_or(SimError::Invariant("combat player"))?;
        (player.snapshot.clone(), player.input, player.pressed_inputs)
    };
    // Seated characters have no walking motor: weapons stay holstered.
    let Some(body_yaw) = world
        .get::<CharacterMotor>(entity)
        .map(|motor| motor.state().body_yaw)
    else {
        return Ok(());
    };
    let alive = snapshot.health > 0.0;
    let wants_fire = (input.fire || pressed.fire) && alive && !riding;
    // A shot from a sprint first leaves the sprint (§9): the trigger drops
    // sprint for a short window and the round leaves only at running speed.
    let firearm = world
        .get::<PlayerInventory>(entity)
        .is_some_and(|gear| gear.inventory.active().id != "fists");
    // Halfway between running and sprinting: the sprint has visibly ended.
    let run_limit = world
        .get_resource::<oren_characters::sim::CharacterDefinition>()
        .map_or(5.25, |definition| {
            definition.run_speed
                + (definition.sprint_speed - definition.run_speed) * SPRINT_FIRE_SHARE
        });
    let horizontal = Vec3::from_array(snapshot.velocity).with_y(0.0).length();
    let sprinting = horizontal > run_limit;
    let mut suppressed = false;
    if let Some(mut gear) = world.get_mut::<PlayerInventory>(entity) {
        if firearm && wants_fire {
            gear.combat.sprint_block = SPRINT_BLOCK_TICKS;
        }
        if gear.combat.sprint_block > 0 {
            gear.combat.sprint_block -= 1;
            suppressed = true;
        }
    }
    if let Some(mut player) = world.get_mut::<AuthoritativePlayer>(entity) {
        player.sprint_suppressed = suppressed;
    }
    let trigger = wants_fire && !(firearm && sprinting);
    let catalog = world.resource::<StartingCatalog>().clone();
    let shooter = snapshot.identity.entity;
    let (intent, outcome, definition_id) = {
        let mut gear = world
            .get_mut::<PlayerInventory>(entity)
            .ok_or(SimError::Invariant("missing player inventory"))?;
        let gear = &mut *gear;
        let speed = Vec3::from_array(snapshot.velocity).with_y(0.0).length();
        let movement = input.movement[0].abs() + input.movement[1].abs() > 0.01;
        let sample = Sample {
            tick,
            body_yaw,
            camera_yaw: input.view_yaw.rem_euclid(std::f32::consts::TAU),
            speed,
            grounded: snapshot.grounded,
            movement,
            running: input.sprint || speed > 3.5,
            trigger,
            aim: input.aim && alive && !riding,
            hands_free: alive && !riding,
        };
        let rules = gear.combat.rules;
        let neutral = Intent {
            mode: Mode::Ordinary,
            body_yaw: None,
            target_yaw: sample.camera_yaw,
            trigger: false,
        };
        let advanced = gear
            .combat
            .aim
            .as_mut()
            .map(|control| control.advance(sample));
        let intent = match advanced {
            Some(Ok(intent)) => intent,
            // A skipped step (for example a map transfer) restarts the state
            // machine; this step stays neutral.
            Some(Err(_)) | None => {
                gear.combat.aim = AimControl::new(rules).ok();
                neutral
            }
        };
        let selection = gear.pending_selection.take();
        let control = match selection.as_deref() {
            Some(id) => Control::Select(id),
            None if pressed.reload && alive => Control::Reload,
            None => Control::None,
        };
        gear.combat.weapon_tick += 1;
        let outcome = gear
            .inventory
            .step(
                gear.combat.weapon_tick,
                Input {
                    trigger: intent.trigger && !riding,
                    control,
                },
            )
            .map_err(|_| SimError::Invariant("weapon fixed tick sequence"))?;
        (intent, outcome, gear.inventory.active().id.to_owned())
    };
    if let (Some(yaw), Some(mut motor)) = (intent.body_yaw, world.get_mut::<CharacterMotor>(entity))
    {
        motor.face_weapon(yaw);
    }
    let definition = catalog
        .catalog()
        .find(&definition_id)
        .ok_or(SimError::Invariant("active weapon definition"))?;
    let ballistics = definition.ballistics().clone();
    let scoped = definition.class() == oren_weapons::WeaponClass::Scoped;
    let current_posture = posture(&snapshot);
    for event in outcome {
        match event {
            Event::Attack(_) => fire(
                world,
                spatial,
                FireContext {
                    entity,
                    shooter,
                    tick,
                    snapshot: &snapshot,
                    view_yaw: input.view_yaw,
                    view_pitch: input.view_pitch,
                    semislide: intent.mode == Mode::Semislide,
                    semislide_yaw: intent.target_yaw,
                    aimed: intent.mode == Mode::Aimed,
                    weapon: &definition_id,
                    ballistics: &ballistics,
                    zones: catalog.catalog().zones(),
                    posture: current_posture,
                    scoped,
                },
                events,
            )?,
            Event::Empty => weapon_event(events, WeaponEvent::Empty { character: shooter }),
            Event::ReloadStarted { ticks, was_empty } => weapon_event(
                events,
                WeaponEvent::ReloadStarted {
                    character: shooter,
                    empty: was_empty,
                    ticks,
                },
            ),
            _ => {}
        }
    }
    let mut gear = world
        .get_mut::<PlayerInventory>(entity)
        .ok_or(SimError::Invariant("missing player inventory"))?;
    let gear = &mut *gear;
    gear.combat.spread.recover(&ballistics.spread, DT);
    gear.combat.recoil.recover(&ballistics.recoil, DT);
    let _ = gear
        .combat
        .breath
        .step(input.sprint && input.aim && scoped, DT);
    let active = gear.inventory.active();
    let state = WeaponState {
        character: shooter,
        weapon: active.id.to_owned(),
        loaded: active.rounds.map_or(0, |r| r.loaded),
        reserve: active.rounds.map_or(0, |r| r.reserve),
        reloading: gear.inventory.reloading(),
        owned: std::iter::once(active.id.to_owned())
            .chain(gear.inventory.stored().map(|item| item.id.to_owned()))
            .take(16)
            .collect(),
    };
    // Bare fists at spawn are the client's assumed default: the handshake and
    // replication order stay untouched until the equipment really changes.
    let bare = state.weapon == "fists"
        && state.loaded == 0
        && state.reserve == 0
        && !state.reloading
        && state.owned.len() == 1;
    if gear.combat.last_state.is_none() && bare {
        gear.combat.last_state = Some(state);
    } else if gear.combat.last_state.as_ref() != Some(&state) {
        gear.combat.last_state = Some(state.clone());
        // State changes are never dropped by the per-step presentation cap.
        events.insert(0, WeaponEvent::State(state));
    }
    Ok(())
}

struct FireContext<'a> {
    entity: Entity,
    shooter: NetId,
    tick: u64,
    snapshot: &'a oren_shared::PlayerSnapshot,
    view_yaw: f32,
    view_pitch: f32,
    semislide: bool,
    semislide_yaw: f32,
    aimed: bool,
    weapon: &'a str,
    ballistics: &'a b::Ballistics,
    zones: ZoneScale,
    posture: Posture,
    scoped: bool,
}

fn fire(
    world: &mut World,
    spatial: &mut SystemState<SpatialQuery<'static, 'static>>,
    context: FireContext<'_>,
    events: &mut Vec<WeaponEvent>,
) -> Result<(), SimError> {
    let FireContext {
        entity,
        shooter,
        tick,
        snapshot,
        view_yaw,
        view_pitch,
        semislide,
        semislide_yaw,
        aimed,
        weapon,
        ballistics,
        zones,
        posture,
        scoped,
    } = context;
    let center = Vec3::from_array(snapshot.position);
    let eye = center
        + Vec3::Y
            * if snapshot.crouched {
                CROUCH_EYE_ABOVE_CENTER
            } else {
                EYE_ABOVE_CENTER
            };
    // Half-slide fires along the body, level; otherwise along the camera.
    let view = if semislide {
        b::direction(semislide_yaw, 0.0)
    } else {
        b::direction(view_yaw, view_pitch)
    };
    let view = Vec3::from_array(view);
    let mut seed = Rng::new(tick ^ (shooter.get() << 20) ^ 0xA5A5_5A5A);
    let (spread_deg, kick) = {
        let mut gear = world
            .get_mut::<PlayerInventory>(entity)
            .ok_or(SimError::Invariant("missing player inventory"))?;
        let combat = &mut gear.combat;
        let spread = combat
            .spread
            .current(&ballistics.spread, posture, aimed, scoped);
        combat.spread.fire(&ballistics.spread);
        let kick = combat
            .recoil
            .fire(&ballistics.recoil, posture, aimed, &mut seed);
        combat.shots = combat.shots.wrapping_add(1);
        (spread, kick)
    };
    let shots = world
        .get::<PlayerInventory>(entity)
        .map_or(0, |gear| gear.combat.shots);
    let forward = view.with_y(0.0).normalize_or(Vec3::NEG_Z);
    let right = Vec3::new(-forward.z, 0.0, forward.x);
    let shoulder = if snapshot.crouched { 0.30 } else { 0.52 };
    let nominal_muzzle = center + Vec3::Y * shoulder + right * 0.22 + forward * 0.55;
    // A barrel pushed against a wall cannot fire from the far side: the
    // muzzle stops just in front of whatever lies between the shoulder and it.
    let shoulder_point = center + Vec3::Y * shoulder;
    let muzzle = match spatial.get(world) {
        Ok(query) => cast(world, &query, entity, shoulder_point, nominal_muzzle).map_or(
            nominal_muzzle,
            |hit| {
                shoulder_point
                    + (nominal_muzzle - shoulder_point).normalize_or_zero()
                        * (hit.distance - MUZZLE_CLEARANCE).max(0.0)
            },
        ),
        Err(_) => nominal_muzzle,
    };

    if ballistics.melee() {
        // A punch reaches from the chest along the facing.
        let chest = center + Vec3::Y * 0.35;
        let reach = chest + forward * ballistics.range;
        world.resource_scope(|_world, mut combat: Mut<Combat>| {
            strike_dummies(
                &mut combat,
                chest,
                reach,
                shooter,
                ballistics.damage,
                zones,
                tick,
                events,
            );
        });
        weapon_event(
            events,
            WeaponEvent::Shot(ShotEvent {
                character: shooter,
                weapon: weapon.to_owned(),
                tick,
                muzzle: chest.to_array(),
                direction: forward.to_array(),
                tracer: false,
                semislide,
                aimed,
                kick: [0.0, 0.0],
                spread: 0.0,
            }),
        );
        return Ok(());
    }

    // The bullet leaves the real muzzle towards the point under the crosshair.
    let target = {
        let far = eye + view * ballistics.range;
        match spatial.get(world) {
            Ok(query) => {
                cast(world, &query, entity, eye, far).map_or(far, |hit| eye + view * hit.distance)
            }
            Err(_) => far,
        }
    };
    let aim_dir = (target - muzzle).normalize_or(view);
    let mut first = aim_dir;
    let mut new_flights = Vec::with_capacity(usize::from(ballistics.pellets));
    for pellet in 0..ballistics.pellets {
        let cone = spread_deg
            + if ballistics.pellets > 1 {
                ballistics.spread.pellet_cone
            } else {
                0.0
            };
        let direction = Vec3::from_array(b::deflect(aim_dir.to_array(), cone, &mut seed));
        if pellet == 0 {
            first = direction;
        }
        if let Some(projectile) = Projectile::launch(
            muzzle.to_array(),
            direction.to_array(),
            ballistics.muzzle_velocity,
            ballistics.range,
        ) {
            new_flights.push(Flight {
                projectile,
                shooter,
                shooter_entity: entity,
                damage: ballistics.damage,
                range: ballistics.range,
                zones,
            });
        }
    }
    {
        let mut combat = world.resource_mut::<Combat>();
        for flight in new_flights {
            if combat.flights.len() < MAX_FLIGHTS {
                combat.flights.push(flight);
            }
        }
    }
    let tracer =
        ballistics.tracer_every != 0 && shots.is_multiple_of(u32::from(ballistics.tracer_every));
    // The shot itself is never dropped by the presentation cap.
    events.push(WeaponEvent::Shot(ShotEvent {
        character: shooter,
        weapon: weapon.to_owned(),
        tick,
        muzzle: muzzle.to_array(),
        direction: first.normalize_or(Vec3::Z).to_array(),
        tracer,
        semislide,
        aimed,
        kick,
        spread: spread_deg.clamp(0.0, 45.0),
    }));
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "a melee strike and a projectile share the same dummy resolution"
)]
fn strike_dummies(
    combat: &mut Combat,
    from: Vec3,
    to: Vec3,
    shooter: NetId,
    damage: f32,
    zones: ZoneScale,
    tick: u64,
    events: &mut Vec<WeaponEvent>,
) -> Option<f32> {
    let nearest = combat
        .dummies
        .iter()
        .enumerate()
        .filter(|(_, dummy)| dummy.down_since.is_none())
        .filter_map(|(index, dummy)| {
            segment_capsule(from, to, dummy.feet, DUMMY_HEIGHT, DUMMY_RADIUS)
                .map(|(t, height)| (index, t, height))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    let (index, t, height) = nearest;
    apply_hit(
        combat, index, height, from, shooter, damage, zones, tick, events,
    );
    Some(t)
}

#[allow(
    clippy::too_many_arguments,
    reason = "hit resolution needs the shooter, zone rules and the event sink"
)]
fn apply_hit(
    combat: &mut Combat,
    index: usize,
    height: f32,
    from: Vec3,
    shooter: NetId,
    damage: f32,
    zones: ZoneScale,
    tick: u64,
    events: &mut Vec<WeaponEvent>,
) {
    let Some(dummy) = combat.dummies.get_mut(index) else {
        return;
    };
    let hit_zone = ZoneScale::zone_at(height, DUMMY_HEIGHT);
    let amount = damage * zones.of(hit_zone);
    dummy.vitals.apply(amount);
    let fatal = dummy.vitals.dead();
    if fatal {
        dummy.down_since = Some(tick);
    }
    let away = dummy.feet - from;
    let hit = HitEvent {
        character: shooter,
        target: dummy.id,
        zone: zone(hit_zone),
        damage: amount,
        health: dummy.vitals.health.clamp(0.0, 100.0),
        armor: dummy.vitals.armor.clamp(0.0, 100.0),
        from_yaw: away.x.atan2(away.z),
        fatal,
    };
    combat.dummies_changed = true;
    // Hits are never dropped: the shooter needs the marker and the score.
    events.push(WeaponEvent::Hit(hit));
}

fn fly(
    world: &mut World,
    spatial: &mut SystemState<SpatialQuery<'static, 'static>>,
    combat: &mut Combat,
    tick: u64,
    events: &mut Vec<WeaponEvent>,
) {
    let materials = world.resource::<Materials>().clone();
    let Ok(query) = spatial.get(world) else {
        return;
    };
    let mut flights = std::mem::take(&mut combat.flights);
    // Vehicle bodies hit this step: applied once the spatial borrow ends.
    let mut vehicle_hits: Vec<(Entity, Vec3, f32)> = Vec::new();
    flights.retain_mut(|flight| {
        let Some(segment) = flight.projectile.advance(DT) else {
            return false;
        };
        let from = Vec3::from_array(segment.from);
        let to = Vec3::from_array(segment.to);
        let length = from.distance(to).max(1e-6);
        let world_hit = cast(world, &query, flight.shooter_entity, from, to);
        let world_t = world_hit.as_ref().map(|hit| hit.distance / length);
        let dummy_hit = combat
            .dummies
            .iter()
            .enumerate()
            .filter(|(_, dummy)| dummy.down_since.is_none())
            .filter_map(|(index, dummy)| {
                segment_capsule(from, to, dummy.feet, DUMMY_HEIGHT, DUMMY_RADIUS)
                    .map(|(t, height)| (index, t, height))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match (dummy_hit, world_t) {
            (Some((index, t, height)), wall) if wall.is_none_or(|w| t <= w) => {
                let distance = flight.projectile.distance_at(&segment, t);
                let ballistics_damage =
                    falloff(flight.damage, flight.range, distance) * flight.projectile.retained;
                apply_hit(
                    combat,
                    index,
                    height,
                    from,
                    flight.shooter,
                    ballistics_damage,
                    flight.zones,
                    tick,
                    events,
                );
                let point = from + (to - from) * t;
                weapon_event(
                    events,
                    WeaponEvent::Impact(ImpactEvent {
                        character: flight.shooter,
                        tick,
                        point: point.to_array(),
                        normal: (from - to).normalize_or(Vec3::Y).to_array(),
                        material: "flesh".into(),
                        effect: ImpactEffect::Flesh,
                        penetrated: false,
                        ricochet: false,
                    }),
                );
                false
            }
            (_, Some(_)) => {
                let Some(hit) = world_hit else {
                    return false;
                };
                let direction = (to - from) / length;
                let point = from + direction * hit.distance;
                let id = material_of(
                    world,
                    &materials.0,
                    hit.entity,
                    from,
                    direction,
                    hit.distance,
                    hit.normal,
                );
                let (id, material) = materials.0.resolve(id);
                if id == "car_body" {
                    let travelled = flight.projectile.travelled;
                    vehicle_hits.push((
                        hit.entity,
                        point,
                        falloff(flight.damage, flight.range, travelled)
                            * flight.projectile.retained,
                    ));
                }
                let mut ricochet_rng = Rng::new(
                    tick ^ (u64::from(point.x.to_bits()) << 7) ^ u64::from(point.z.to_bits()),
                );
                let ricochet =
                    material.penetration.is_none() && ricochet_rng.unit() < material.ricochet;
                let strike = flight.projectile.strike(point.to_array(), &material);
                let normal = hit.normal.normalize_or(Vec3::Y);
                weapon_event(
                    events,
                    WeaponEvent::Impact(ImpactEvent {
                        character: flight.shooter,
                        tick,
                        point: point.to_array(),
                        normal: normal.to_array(),
                        material: id.to_owned(),
                        effect: effect(material.effect),
                        penetrated: strike == Strike::Penetrated,
                        ricochet,
                    }),
                );
                strike == Strike::Penetrated
            }
            _ => true,
        }
    });
    combat.flights = flights;
    for (body, point, damage) in vehicle_hits {
        crate::vehicle_damage::bullet(world, body, point, damage);
    }
}

fn falloff(damage: f32, range: f32, distance: f32) -> f32 {
    let half = range * 0.5;
    if distance <= half {
        damage
    } else {
        damage * (1.0 - 0.5 * ((distance - half) / half).clamp(0.0, 1.0))
    }
}

fn place_dummy(world: &mut World, feet: Vec3, yaw: f32) -> Result<NetId, SimError> {
    if world.resource::<Combat>().dummies.len() >= MAX_DUMMIES {
        return Err(SimError::Gameplay(format!(
            "Уже стоит {MAX_DUMMIES} манекенов. /dummy clear убирает их."
        )));
    }
    let id = world.resource_mut::<Session>().ids.allocate()?;
    let mut combat = world.resource_mut::<Combat>();
    combat.dummies.push(Dummy {
        id,
        feet,
        yaw,
        vitals: Vitals::default(),
        down_since: None,
    });
    combat.dummies_changed = true;
    Ok(id)
}

fn player_frame(world: &World) -> Result<(Vec3, f32, Vec3), SimError> {
    let entity = world
        .resource::<Session>()
        .player
        .ok_or(SimError::Invariant("dummy session"))?;
    let player = world
        .get::<AuthoritativePlayer>(entity)
        .ok_or(SimError::Invariant("dummy player"))?;
    let center = Vec3::from_array(player.snapshot.position);
    let feet = center - Vec3::Y * player.snapshot.capsule_height * 0.5;
    let yaw = player.input.view_yaw;
    Ok((feet, yaw, Vec3::from_array(b::direction(yaw, 0.0))))
}

/// `/dummy [clear]`: place a training dummy four metres ahead, facing the player.
pub(crate) fn dummy(world: &mut World, command: &ParsedCommand) -> Result<String, SimError> {
    if let [oren_chat::sim::ArgumentValue::Text(word)] = command.arguments() {
        if word == "clear" {
            let mut combat = world.resource_mut::<Combat>();
            let count = combat.dummies.len();
            combat.dummies.clear();
            combat.dummies_changed = true;
            return Ok(format!("Убрано манекенов: {count}."));
        }
        return Err(SimError::Gameplay(
            "Используйте /dummy или /dummy clear".into(),
        ));
    }
    let (feet, yaw, forward) = player_frame(world)?;
    place_dummy(world, feet + forward * 4.0, yaw + std::f32::consts::PI)?;
    Ok("Манекен поставлен в 4 м перед вами: здоровье 100, броня 100.".into())
}

/// `/range`: set up a shooting range with targets at 5, 10, 25, 50 and 100 m.
pub(crate) fn range(world: &mut World, _command: &ParsedCommand) -> Result<String, SimError> {
    let (feet, yaw, forward) = player_frame(world)?;
    {
        let mut combat = world.resource_mut::<Combat>();
        combat.dummies.clear();
        combat.dummies_changed = true;
    }
    let right = Vec3::new(-forward.z, 0.0, forward.x);
    for (i, distance) in [5.0_f32, 10.0, 25.0, 50.0, 100.0].into_iter().enumerate() {
        let offset = right * ((i as f32 - 2.0) * 1.5);
        place_dummy(
            world,
            feet + forward * distance + offset,
            yaw + std::f32::consts::PI,
        )?;
    }
    Ok("Стрельбище: мишени на 5, 10, 25, 50 и 100 м.".into())
}
