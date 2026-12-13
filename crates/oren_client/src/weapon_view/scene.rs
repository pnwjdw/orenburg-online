//! Pooled 3D presentation of weapon events: tracers, muzzle flashes with
//! light, barrel smoke after a burst, physical casings, impact puffs, bullet
//! holes and glass cracks, and training dummies that flinch and fall along
//! the hit. Pools are allocated once; replaying an event only moves and
//! reveals an existing entity.
use super::{SoundCue, WeaponFeed};
use crate::{client_input::InputRuntime, replication::ClientWorld};
use bevy::prelude::*;
use oren_shared::{ImpactEffect, NetId, WeaponEvent};
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

const TRACERS: usize = 24;
const FLASHES: usize = 8;
const PUFFS: usize = 64;
const DECALS: usize = 160;
const SMOKES: usize = 16;
const CASINGS: usize = 48;
/// Visual tracer speed, metres per second (slower than the bullet so it reads).
const TRACER_SPEED: f32 = 260.0;
const TRACER_LENGTH: f32 = 2.4;
const FLASH_SECONDS: f32 = 0.05;
const PUFF_SECONDS: f32 = 0.55;
const DECAL_SECONDS: f32 = 30.0;
const SMOKE_SECONDS: f32 = 1.4;
const CASING_SECONDS: f32 = 4.0;
/// Muzzle height above the shooter's feet when standing (server geometry).
const MUZZLE_ABOVE_FEET: f32 = 1.43;
/// Shots within one second that leave the barrel smoking.
const SMOKE_AFTER_SHOTS: usize = 3;
/// Flinch length of a hit dummy, seconds.
const FLINCH_SECONDS: f32 = 0.3;
/// Time a killed dummy takes to fall, seconds.
const FALL_SECONDS: f32 = 0.45;

#[derive(Clone, Copy)]
struct Slot {
    entity: Entity,
    age: f32,
    life: f32,
    origin: Vec3,
    direction: Vec3,
    reach: f32,
    /// Size variant or scale factor.
    size: f32,
    /// Roll around the direction, radians.
    roll: f32,
    velocity: Vec3,
    floor: f32,
    bounced: bool,
    shell: bool,
}

impl Slot {
    fn idle(entity: Entity) -> Self {
        Self {
            entity,
            age: f32::MAX,
            life: 0.0,
            origin: Vec3::ZERO,
            direction: Vec3::Z,
            reach: 0.0,
            size: 1.0,
            roll: 0.0,
            velocity: Vec3::ZERO,
            floor: 0.0,
            bounced: false,
            shell: false,
        }
    }

    fn start(&mut self, life: f32, origin: Vec3, direction: Vec3) {
        *self = Self {
            age: 0.0,
            life,
            origin,
            direction,
            ..Self::idle(self.entity)
        };
    }
}

#[derive(Default)]
struct Pool {
    slots: Vec<Slot>,
    next: usize,
}

impl Pool {
    fn take(&mut self) -> Option<&mut Slot> {
        if self.slots.is_empty() {
            return None;
        }
        let index = self.next % self.slots.len();
        self.next = (index + 1) % self.slots.len();
        self.slots.get_mut(index)
    }
}

/// Deterministic 0..1 value from a seed, for presentation variety only.
pub(crate) fn unit_hash(seed: u64) -> f32 {
    let mut x = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// Rotation of a dummy: facing, plus a flinch or a fall along the push.
pub(crate) fn dummy_rotation(yaw: f32, push: Vec3, flinch: f32, fall: f32) -> Quat {
    let facing = Quat::from_rotation_y(yaw);
    let push = push.with_y(0.0).normalize_or_zero();
    if push == Vec3::ZERO {
        return facing;
    }
    // Tipping away from the shooter: rotate about the horizontal axis that
    // carries +Y towards the push direction.
    let axis = Vec3::Y.cross(push).normalize_or(Vec3::X);
    let angle = std::f32::consts::FRAC_PI_2 * fall.clamp(0.0, 1.0) + 0.3 * flinch.clamp(0.0, 1.0);
    Quat::from_axis_angle(axis, angle) * facing
}

struct Dummy {
    root: Entity,
    parts: [Entity; 2],
    flinch_age: f32,
    flinch_strength: f32,
    push: Vec3,
    fall: f32,
    fallen: bool,
}

/// Pools and dummy entities of the weapon scene.
#[derive(Default, Resource)]
pub(crate) struct WeaponScene {
    ready: bool,
    tracers: Pool,
    flashes: Pool,
    puffs: Pool,
    decals: Pool,
    smokes: Pool,
    casings: Pool,
    puff_materials: Vec<(ImpactEffect, Handle<StandardMaterial>)>,
    decal_materials: Option<(Handle<StandardMaterial>, Handle<StandardMaterial>)>,
    casing_materials: Option<(Handle<StandardMaterial>, Handle<StandardMaterial>)>,
    dummies: BTreeMap<NetId, Dummy>,
    dummy_mesh: Option<(Handle<Mesh>, Handle<Mesh>)>,
    dummy_materials: Option<(Handle<StandardMaterial>, Handle<StandardMaterial>)>,
    revision: u64,
    recent_shots: VecDeque<f32>,
    clock: f32,
    last_smoke: f32,
}

/// Aim zoom bookkeeping on the follow camera.
#[derive(Default, Resource)]
pub(crate) struct AimZoom {
    base: Option<f32>,
    applied: Option<f32>,
    pub(crate) factor: f32,
}

/// Install the weapon presentation systems.
pub(crate) fn install(app: &mut App) {
    super::held::install(app);
    app.init_resource::<WeaponScene>()
        .init_resource::<AimZoom>()
        .add_systems(
            Update,
            (present_weapons, apply_recoil, aim_zoom, project_impact)
                .chain()
                .after(crate::update_bridge)
                .after(crate::arena_view::FollowCameraStep),
        );
}

fn effect_color(effect: ImpactEffect) -> Color {
    match effect {
        ImpactEffect::Dust => Color::srgba(0.62, 0.6, 0.56, 0.75),
        ImpactEffect::BrickDust => Color::srgba(0.7, 0.36, 0.25, 0.75),
        ImpactEffect::Sparks => Color::srgba(1.0, 0.78, 0.3, 0.95),
        ImpactEffect::Splinters => Color::srgba(0.55, 0.4, 0.22, 0.85),
        ImpactEffect::Shards => Color::srgba(0.85, 0.85, 0.85, 0.8),
        ImpactEffect::Cracks => Color::srgba(0.8, 0.9, 1.0, 0.7),
        ImpactEffect::Soil => Color::srgba(0.36, 0.27, 0.18, 0.85),
        ImpactEffect::Snow => Color::srgba(0.95, 0.97, 1.0, 0.85),
        ImpactEffect::Splash => Color::srgba(0.7, 0.82, 0.95, 0.7),
        ImpactEffect::Flesh => Color::srgba(0.45, 0.05, 0.04, 0.8),
    }
}

const EFFECTS: [ImpactEffect; 10] = [
    ImpactEffect::Dust,
    ImpactEffect::BrickDust,
    ImpactEffect::Sparks,
    ImpactEffect::Splinters,
    ImpactEffect::Shards,
    ImpactEffect::Cracks,
    ImpactEffect::Soil,
    ImpactEffect::Snow,
    ImpactEffect::Splash,
    ImpactEffect::Flesh,
];

fn spawn_pool(
    commands: &mut Commands,
    count: usize,
    mesh: &Handle<Mesh>,
    material: &Handle<StandardMaterial>,
    light: bool,
    name: &'static str,
) -> Pool {
    let slots = (0..count)
        .map(|_| {
            let mut entity = commands.spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                Transform::from_scale(Vec3::ZERO),
                Visibility::Hidden,
                Name::new(name),
            ));
            if light {
                entity.insert(PointLight {
                    color: Color::srgb(1.0, 0.8, 0.45),
                    intensity: 0.0,
                    range: 6.0,
                    shadow_maps_enabled: false,
                    ..default()
                });
            }
            Slot::idle(entity.id())
        })
        .collect();
    Pool { slots, next: 0 }
}

fn glow(
    materials: &mut Assets<StandardMaterial>,
    color: Color,
    emissive: f32,
) -> Handle<StandardMaterial> {
    let linear = color.to_linear();
    materials.add(StandardMaterial {
        base_color: color,
        emissive: LinearRgba::rgb(linear.red, linear.green, linear.blue) * emissive,
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        ..default()
    })
}

fn matte(
    materials: &mut Assets<StandardMaterial>,
    color: Color,
    metallic: f32,
) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial {
        base_color: color,
        metallic,
        perceptual_roughness: if metallic > 0.0 { 0.35 } else { 1.0 },
        alpha_mode: if color.alpha() < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..default()
    })
}

fn prepare(
    scene: &mut WeaponScene,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) {
    let cube = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let ball = meshes.add(Sphere::new(0.5));
    let disc = meshes.add(Cylinder::new(0.5, 0.004));
    let casing = meshes.add(Cylinder::new(0.5, 1.0));
    let tracer = glow(materials, Color::srgba(1.0, 0.86, 0.45, 0.9), 6.0);
    let flash = glow(materials, Color::srgba(1.0, 0.75, 0.35, 0.85), 10.0);
    let smoke = materials.add(StandardMaterial {
        base_color: Color::srgba(0.75, 0.75, 0.75, 0.22),
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        ..default()
    });
    scene.decal_materials = Some((
        matte(materials, Color::srgba(0.06, 0.05, 0.05, 0.85), 0.0),
        glow(materials, Color::srgba(0.92, 0.96, 1.0, 0.8), 0.6),
    ));
    scene.casing_materials = Some((
        matte(materials, Color::srgb(0.78, 0.6, 0.25), 0.9),
        matte(materials, Color::srgb(0.65, 0.1, 0.08), 0.0),
    ));
    scene.puff_materials = EFFECTS
        .iter()
        .map(|effect| {
            let emissive = if *effect == ImpactEffect::Sparks {
                8.0
            } else {
                0.4
            };
            (*effect, glow(materials, effect_color(*effect), emissive))
        })
        .collect();
    let dust = scene
        .puff_materials
        .first()
        .map(|(_, handle)| handle.clone())
        .unwrap_or_default();
    let hole = scene
        .decal_materials
        .as_ref()
        .map(|(hole, _)| hole.clone())
        .unwrap_or_default();
    let brass = scene
        .casing_materials
        .as_ref()
        .map(|(brass, _)| brass.clone())
        .unwrap_or_default();
    scene.tracers = spawn_pool(commands, TRACERS, &cube, &tracer, false, "weapon-effect");
    scene.flashes = spawn_pool(commands, FLASHES, &cube, &flash, true, "weapon-effect");
    scene.puffs = spawn_pool(commands, PUFFS, &ball, &dust, false, "weapon-effect");
    scene.decals = spawn_pool(commands, DECALS, &disc, &hole, false, "weapon-effect");
    scene.smokes = spawn_pool(commands, SMOKES, &ball, &smoke, false, "weapon-smoke");
    scene.casings = spawn_pool(commands, CASINGS, &casing, &brass, false, "weapon-casing");
    scene.dummy_mesh = Some((
        meshes.add(Capsule3d::new(0.26, 1.0)),
        meshes.add(Sphere::new(0.13)),
    ));
    scene.dummy_materials = Some((
        matte(materials, Color::srgb(0.78, 0.56, 0.3), 0.0),
        matte(materials, Color::srgb(0.35, 0.33, 0.3), 0.0),
    ));
    scene.ready = true;
}

fn vec(v: [f32; 3]) -> Vec3 {
    Vec3::from_array(v)
}

fn show(visibility: &mut Visibility, visible: bool) {
    let wanted = if visible {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    if *visibility != wanted {
        *visibility = wanted;
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one pass replays every pooled weapon effect in event order"
)]
fn present_weapons(
    mut commands: Commands,
    mut world: ResMut<ClientWorld>,
    mut scene: ResMut<WeaponScene>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    time: Res<Time>,
    mut effects: Query<(&mut Transform, &mut Visibility)>,
    mut lights: Query<&mut PointLight>,
    mut swap_materials: Query<&mut MeshMaterial3d<StandardMaterial>>,
) {
    let scene = &mut *scene;
    if !scene.ready {
        prepare(scene, &mut commands, &mut meshes, &mut materials);
        return;
    }
    let dt = time.delta_secs().clamp(0.0, 0.25);
    scene.clock += dt;
    let clock = scene.clock;
    let local_feet = world.identity.as_ref().and_then(|identity| {
        world.snapshots.latest().and_then(|snapshot| {
            snapshot
                .players
                .iter()
                .find(|player| player.identity.entity == identity.entity)
                .map(|player| {
                    (
                        identity.entity,
                        player.position[1] - player.capsule_height * 0.5,
                    )
                })
        })
    });
    let feed: &mut WeaponFeed = &mut world.weapons;
    let events: Vec<WeaponEvent> = feed.transient.drain(..).collect();
    for event in events {
        match event {
            WeaponEvent::Shot(shot) => {
                let muzzle = vec(shot.muzzle);
                let direction = vec(shot.direction).normalize_or(Vec3::NEG_Z);
                let variant = unit_hash(shot.tick ^ (shot.character.get() << 32));
                if let Some(slot) = scene.flashes.take() {
                    slot.start(FLASH_SECONDS, muzzle + direction * 0.06, direction);
                    // Four sizes and a random roll: no two flashes look alike.
                    slot.size = 0.8 + 0.15 * (variant * 4.0).floor();
                    slot.roll = variant * std::f32::consts::TAU;
                }
                if shot.tracer
                    && let Some(slot) = scene.tracers.take()
                {
                    slot.start(0.6, muzzle, direction);
                    slot.reach = 150.0;
                }
                // Barrel smoke after a quick series.
                scene.recent_shots.push_back(clock);
                while scene
                    .recent_shots
                    .front()
                    .is_some_and(|at| clock - at > 1.0)
                {
                    scene.recent_shots.pop_front();
                }
                if scene.recent_shots.len() >= SMOKE_AFTER_SHOTS
                    && clock - scene.last_smoke > 0.2
                    && let Some(slot) = scene.smokes.take()
                {
                    slot.start(SMOKE_SECONDS, muzzle, direction);
                    scene.last_smoke = clock;
                }
                // Casing out of the ejection port, to the right and up.
                if shot.weapon != "fists"
                    && let Some(slot) = scene.casings.take()
                {
                    let flat = direction.with_y(0.0).normalize_or(Vec3::NEG_Z);
                    let right = Vec3::new(-flat.z, 0.0, flat.x);
                    let floor = match local_feet {
                        Some((id, feet)) if id == shot.character => feet,
                        _ => muzzle.y - MUZZLE_ABOVE_FEET,
                    };
                    slot.start(CASING_SECONDS, muzzle - direction * 0.4, direction);
                    slot.velocity =
                        right * (1.6 + variant) + Vec3::Y * (1.4 + 0.6 * variant) - flat * 0.3;
                    slot.floor = floor;
                    slot.shell = shot.weapon == "shotgun";
                    slot.roll = variant * 9.0;
                    let entity = slot.entity;
                    let shell = slot.shell;
                    if let Some((brass, red)) = &scene.casing_materials
                        && let Ok(mut material) = swap_materials.get_mut(entity)
                    {
                        material.0 = if shell { red.clone() } else { brass.clone() };
                    }
                }
            }
            WeaponEvent::Impact(impact) => {
                let point = vec(impact.point);
                let normal = vec(impact.normal).normalize_or(Vec3::Y);
                let variant = unit_hash(
                    impact.tick
                        ^ u64::from(point.x.to_bits())
                        ^ (u64::from(point.z.to_bits()) << 21),
                );
                if let Some(slot) = scene.puffs.take() {
                    slot.start(PUFF_SECONDS, point + normal * 0.05, normal);
                    // Not every hit throws the same plume.
                    slot.size = 0.7 + 0.6 * variant;
                    let entity = slot.entity;
                    if let Some((_, handle)) = scene
                        .puff_materials
                        .iter()
                        .find(|(effect, _)| *effect == impact.effect)
                        && let Ok(mut material) = swap_materials.get_mut(entity)
                    {
                        material.0 = handle.clone();
                    }
                }
                let leaves_mark = !matches!(
                    impact.effect,
                    ImpactEffect::Splash | ImpactEffect::Snow | ImpactEffect::Flesh
                );
                if leaves_mark && let Some(slot) = scene.decals.take() {
                    let glass = impact.effect == ImpactEffect::Cracks;
                    slot.start(DECAL_SECONDS, point + normal * 0.006, normal);
                    slot.size = if glass {
                        0.14 + 0.08 * variant
                    } else {
                        0.05 + 0.04 * variant
                    };
                    slot.roll = variant * std::f32::consts::TAU;
                    let entity = slot.entity;
                    if let Some((hole, crack)) = &scene.decal_materials
                        && let Ok(mut material) = swap_materials.get_mut(entity)
                    {
                        material.0 = if glass { crack.clone() } else { hole.clone() };
                    }
                }
            }
            WeaponEvent::Hit(hit) => {
                if let Some(dummy) = scene.dummies.get_mut(&hit.target) {
                    dummy.flinch_age = 0.0;
                    dummy.flinch_strength = (hit.damage / 40.0).clamp(0.3, 1.0);
                    dummy.push = Vec3::new(hit.from_yaw.sin(), 0.0, hit.from_yaw.cos());
                }
            }
            _ => {}
        }
    }

    let up_from = |direction: Vec3| Quat::from_rotation_arc(Vec3::Y, direction);
    for slot in &mut scene.tracers.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let travelled = slot.age * TRACER_SPEED;
        let visible = slot.age < slot.life && travelled < slot.reach;
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            if visible {
                let head = slot.origin + slot.direction * travelled;
                let tail_length = TRACER_LENGTH.min(travelled).max(0.05);
                transform.translation = head - slot.direction * tail_length * 0.5;
                transform.rotation = Quat::from_rotation_arc(Vec3::Z, slot.direction);
                transform.scale = Vec3::new(0.025, 0.025, tail_length);
            }
        }
    }
    for slot in &mut scene.flashes.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let visible = slot.age < slot.life;
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            transform.translation = slot.origin;
            transform.rotation =
                Quat::from_rotation_arc(Vec3::Z, slot.direction) * Quat::from_rotation_z(slot.roll);
            transform.scale = if visible {
                Vec3::new(0.09, 0.09, 0.22) * slot.size
            } else {
                Vec3::ZERO
            };
        }
        if let Ok(mut light) = lights.get_mut(slot.entity) {
            light.intensity = if visible { 60_000.0 * slot.size } else { 0.0 };
        }
    }
    for slot in &mut scene.puffs.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let visible = slot.age < slot.life;
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            if visible {
                let t = slot.age / slot.life.max(1e-3);
                transform.translation = slot.origin + slot.direction * 0.25 * t;
                transform.scale = Vec3::splat((0.06 + 0.3 * t) * slot.size);
            }
        }
    }
    for slot in &mut scene.decals.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let visible = slot.age < slot.life;
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            if visible {
                transform.translation = slot.origin;
                transform.rotation = up_from(slot.direction) * Quat::from_rotation_y(slot.roll);
                transform.scale = Vec3::new(slot.size, 1.0, slot.size);
            }
        }
    }
    for slot in &mut scene.smokes.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let visible = slot.age < slot.life;
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            if visible {
                let t = slot.age / slot.life.max(1e-3);
                transform.translation =
                    slot.origin + Vec3::Y * (0.45 * slot.age) + slot.direction * (0.15 * t);
                transform.scale = Vec3::splat(0.05 + 0.32 * t);
            }
        }
    }
    let mut landed = Vec::new();
    for slot in &mut scene.casings.slots {
        slot.age = slot.age.saturating_add_f(dt);
        let visible = slot.age < slot.life;
        if visible {
            slot.velocity.y -= 9.81 * dt;
            slot.origin += slot.velocity * dt;
            if slot.origin.y < slot.floor + 0.006 {
                slot.origin.y = slot.floor + 0.006;
                if slot.velocity.y < -0.4 && !slot.bounced {
                    landed.push((slot.origin, slot.shell));
                    slot.bounced = true;
                }
                slot.velocity.y = -slot.velocity.y * 0.3;
                slot.velocity.x *= 0.55;
                slot.velocity.z *= 0.55;
            } else {
                slot.roll += dt * 14.0;
            }
        }
        if let Ok((mut transform, mut visibility)) = effects.get_mut(slot.entity) {
            show(&mut visibility, visible);
            if visible {
                let (radius, length) = if slot.shell {
                    (0.011, 0.06)
                } else {
                    (0.0055, 0.024)
                };
                transform.translation = slot.origin;
                transform.rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)
                    * Quat::from_rotation_x(slot.roll);
                transform.scale = Vec3::new(radius * 2.0, length, radius * 2.0);
            }
        }
    }
    for (position, shell) in landed {
        feed.push_sound(SoundCue::at(
            if shell {
                oren_audio::WeaponCue::Shell
            } else {
                oren_audio::WeaponCue::Casing
            },
            Some(position.to_array()),
        ));
    }

    // Dummies: kept per identity; the authoritative list moves, adds and removes them.
    let (Some((body, head)), Some((alive, down))) =
        (scene.dummy_mesh.clone(), scene.dummy_materials.clone())
    else {
        return;
    };
    if scene.revision != feed.dummies_revision {
        scene.revision = feed.dummies_revision;
        let present: Vec<NetId> = feed.dummies.iter().map(|dummy| dummy.id).collect();
        let removed: Vec<NetId> = scene
            .dummies
            .keys()
            .filter(|id| !present.contains(id))
            .copied()
            .collect();
        for id in removed {
            if let Some(dummy) = scene.dummies.remove(&id) {
                commands.entity(dummy.root).despawn();
            }
        }
        for state in &feed.dummies {
            let fallen = state.health <= 0.0;
            let dummy = scene.dummies.entry(state.id).or_insert_with(|| {
                let mut parts = [Entity::PLACEHOLDER; 2];
                let root = commands
                    .spawn((
                        Transform::from_translation(vec(state.position)),
                        Visibility::Visible,
                        Name::new("training-dummy"),
                    ))
                    .with_children(|parent| {
                        parts[0] = parent
                            .spawn((
                                Mesh3d(body.clone()),
                                MeshMaterial3d(alive.clone()),
                                Transform::from_xyz(0.0, 0.78, 0.0),
                            ))
                            .id();
                        parts[1] = parent
                            .spawn((
                                Mesh3d(head.clone()),
                                MeshMaterial3d(alive.clone()),
                                Transform::from_xyz(0.0, 1.62, 0.0),
                            ))
                            .id();
                    })
                    .id();
                Dummy {
                    root,
                    parts,
                    flinch_age: f32::MAX,
                    flinch_strength: 0.0,
                    push: Vec3::ZERO,
                    fall: 0.0,
                    fallen: false,
                }
            });
            if dummy.fallen != fallen {
                dummy.fallen = fallen;
                if !fallen {
                    dummy.fall = 0.0;
                    dummy.push = Vec3::ZERO;
                }
                for part in dummy.parts {
                    if let Ok(mut material) = swap_materials.get_mut(part) {
                        material.0 = if fallen { down.clone() } else { alive.clone() };
                    }
                }
            }
        }
    }
    for state in &feed.dummies {
        let Some(dummy) = scene.dummies.get_mut(&state.id) else {
            continue;
        };
        dummy.flinch_age = dummy.flinch_age.saturating_add_f(dt);
        if dummy.fallen {
            dummy.fall = (dummy.fall + dt / FALL_SECONDS).min(1.0);
        }
        let flinch = if dummy.flinch_age < FLINCH_SECONDS && !dummy.fallen {
            dummy.flinch_strength * (std::f32::consts::PI * dummy.flinch_age / FLINCH_SECONDS).sin()
        } else {
            0.0
        };
        // A body knocked down without a known direction falls backwards.
        let push = if dummy.push == Vec3::ZERO && dummy.fallen {
            Quat::from_rotation_y(state.yaw) * Vec3::NEG_Z
        } else {
            dummy.push
        };
        if let Ok((mut transform, _)) = effects.get_mut(dummy.root) {
            transform.translation = vec(state.position) + Vec3::Y * (0.12 * dummy.fall);
            transform.rotation = dummy_rotation(state.yaw, push, flinch, dummy.fall);
        }
    }
}

/// Project the local character's last bullet impact onto the screen, so the
/// HUD can show where a body-led (semislide) shot really landed.
fn project_impact(
    mut world: ResMut<ClientWorld>,
    cameras: Query<(&Camera, &GlobalTransform), With<crate::arena_view::FollowCamera>>,
) {
    let feed = &mut world.weapons;
    feed.impact_screen = None;
    let Some((point, at)) = feed.last_impact else {
        return;
    };
    if at.elapsed() > super::hud::IMPACT_MARK {
        return;
    }
    let Ok((camera, transform)) = cameras.single() else {
        return;
    };
    feed.impact_screen = camera
        .world_to_viewport(transform, Vec3::from_array(point))
        .ok()
        .map(|screen| [screen.x, screen.y]);
}

/// Apply the authoritative recoil kick to the camera and its 60% return.
fn apply_recoil(
    mut world: ResMut<ClientWorld>,
    input: Option<ResMut<InputRuntime>>,
    time: Res<Time>,
) {
    let delta = world.weapons.recoil.take(Instant::now(), time.delta_secs());
    if let Some(mut input) = input {
        input.add_view_kick(delta[0], delta[1]);
    }
}

/// Narrow the field of view while aiming down sights.
fn aim_zoom(
    world: Res<ClientWorld>,
    input: Option<Res<InputRuntime>>,
    time: Res<Time>,
    mut zoom: ResMut<AimZoom>,
    mut cameras: Query<(&mut Projection, &mut Transform), With<crate::arena_view::FollowCamera>>,
) {
    let aiming = input.as_ref().is_some_and(|input| input.aiming()) && world.weapons.armed();
    let target = match world
        .weapons
        .state
        .as_ref()
        .map(|state| state.weapon.as_str())
    {
        Some("scoped") if aiming => 0.3,
        Some("rifle") if aiming => 0.72,
        _ if aiming => 0.85,
        _ => 1.0,
    };
    if zoom.factor <= 0.0 {
        zoom.factor = 1.0;
    }
    let rate = (time.delta_secs() / 0.2).clamp(0.0, 1.0);
    zoom.factor += (target - zoom.factor) * rate;
    if (zoom.factor - target).abs() < 1e-3 {
        zoom.factor = target;
    }
    let Ok((mut projection, mut transform)) = cameras.single_mut() else {
        return;
    };
    // Through the scope the view leaves the shoulder for the eye, along the
    // same ray the server fires: the own head and rifle stay out of the lens.
    if scoped_view(&world, zoom.factor)
        && let Some(input) = input.as_ref()
        && let Some(centre) = local_centre(&world)
    {
        let rotation =
            Quat::from_rotation_y(input.view_yaw) * Quat::from_rotation_x(input.view_pitch);
        transform.translation = centre + Vec3::Y * EYE_ABOVE_CENTRE + rotation * Vec3::NEG_Z * 0.3;
        transform.rotation = rotation;
    }
    let Projection::Perspective(lens) = &mut *projection else {
        return;
    };
    if zoom.applied != Some(lens.fov) {
        zoom.base = Some(lens.fov);
    }
    let Some(base) = zoom.base else {
        return;
    };
    let fov = base * zoom.factor;
    if (fov - lens.fov).abs() > 1e-6 {
        lens.fov = fov;
    }
    zoom.applied = Some(lens.fov);
}

/// Eye height above the capsule centre, as in the server's aim ray.
const EYE_ABOVE_CENTRE: f32 = 0.72;

/// The scoped rifle is raised far enough that the view is the scope's.
pub(crate) fn scoped_view(world: &ClientWorld, zoom_factor: f32) -> bool {
    zoom_factor < 0.6
        && world
            .weapons
            .state
            .as_ref()
            .is_some_and(|state| state.weapon == "scoped")
}

fn local_centre(world: &ClientWorld) -> Option<Vec3> {
    let id = world.identity.as_ref()?.entity;
    world
        .snapshots
        .latest()?
        .players
        .iter()
        .find(|player| player.identity.entity == id)
        .map(|player| Vec3::from_array(player.position))
}

trait SaturatingAdd {
    fn saturating_add_f(self, dt: f32) -> f32;
}

impl SaturatingAdd for f32 {
    fn saturating_add_f(self, dt: f32) -> f32 {
        if self >= 1.0e6 { self } else { self + dt }
    }
}
