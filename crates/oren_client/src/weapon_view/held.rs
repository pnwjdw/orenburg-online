//! The weapon visible in the character's hand. Neutral procedural models per
//! class (no real brands): one merged mesh each, placed at the right hand and
//! pointed along the aim, lowered at rest, hidden while seated or bare-handed.
use crate::{client_input::InputRuntime, replication::ClientWorld};
use bevy::prelude::*;
use bevy::transform::TransformSystems;
use oren_characters::view::CharacterVisual;
use std::time::{Duration, Instant};

const HAND_BONES: [&str; 2] = ["hand_r", "-R-Hand"];
/// The weapon stays raised this long after the last shot.
const RAISED_AFTER_SHOT: Duration = Duration::from_millis(1200);

/// Spawned weapon models and the cached hand bone.
#[derive(Default, Resource)]
pub(crate) struct HeldWeapon {
    models: Vec<(&'static str, Entity)>,
    hand: Option<(Entity, Entity)>,
    raise: f32,
    shots_seen: u64,
    last_shot: Option<Instant>,
    active: Option<&'static str>,
    draw: f32,
    kick: f32,
    sway: Vec2,
    last_view: Option<(f32, f32)>,
    bob_phase: f32,
}

/// Motion layered on the first-person weapon.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ViewmodelMotion {
    /// Step cycle phase, radians.
    pub(crate) bob: f32,
    /// Horizontal speed, m/s.
    pub(crate) speed: f32,
    /// Lag behind the view, radians (yaw, pitch).
    pub(crate) sway: Vec2,
    /// Recoil push 0..1.
    pub(crate) kick: f32,
}

/// First-person weapon pose for a camera: low on the right at the hip, along
/// the sight line when aimed, with step bob, view lag and recoil push.
pub(crate) fn viewmodel(
    camera: Transform,
    id: &str,
    raise: f32,
    motion: ViewmodelMotion,
) -> Transform {
    let long = long_gun(id);
    // Grip distances from the eye: a long gun's grip sits a hand's length in
    // front of the shoulder, a pistol is held at arm's length.
    let hip = if long {
        Vec3::new(0.16, -0.18, -0.38)
    } else {
        Vec3::new(0.15, -0.17, -0.45)
    };
    let aimed = if long {
        Vec3::new(0.0, -0.075, -0.32)
    } else {
        Vec3::new(0.0, -0.075, -0.50)
    };
    let walking = (motion.speed / 4.0).clamp(0.0, 1.5) * (1.0 - 0.7 * raise);
    let bob = Vec3::new(
        0.006 * motion.bob.sin(),
        0.008 * (2.0 * motion.bob).sin().abs(),
        0.0,
    ) * walking;
    let push = Vec3::new(0.0, 0.012, 0.05) * motion.kick.clamp(0.0, 1.0);
    let offset = hip.lerp(aimed, raise.clamp(0.0, 1.0)) + bob + push;
    let lag = Quat::from_rotation_y(motion.sway.x) * Quat::from_rotation_x(motion.sway.y);
    let cant = Quat::from_rotation_z(0.06 * (1.0 - raise.clamp(0.0, 1.0)));
    let muzzle_rise = Quat::from_rotation_x(0.12 * motion.kick.clamp(0.0, 1.0));
    Transform::from_translation(camera.translation + camera.rotation * offset)
        .with_rotation(camera.rotation * lag * cant * muzzle_rise)
}

/// Install the held-weapon presentation after transform propagation.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<HeldWeapon>()
        .add_systems(PostUpdate, place_weapon.after(TransformSystems::Propagate));
}

/// Surface finish of a model part, baked into vertex colours so a class is
/// still one mesh and one material.
#[derive(Clone, Copy)]
enum Finish {
    /// Blued steel: slide, barrel, receiver.
    Steel,
    /// Black polymer: frame, grip, magazine.
    Polymer,
    /// Oiled wood: stock and pump of the shotgun.
    Wood,
    /// Olive composite stock of the scoped rifle.
    Olive,
}

impl Finish {
    fn colour(self) -> [f32; 4] {
        match self {
            Self::Steel => [0.16, 0.165, 0.175, 1.0],
            Self::Polymer => [0.055, 0.055, 0.06, 1.0],
            Self::Wood => [0.36, 0.2, 0.1, 1.0],
            Self::Olive => [0.25, 0.27, 0.18, 1.0],
        }
    }
}

fn part(mesh: impl Into<Mesh>, at: [f32; 3], rotation: Quat, finish: Finish) -> Mesh {
    let mut mesh: Mesh = mesh
        .into()
        .transformed_by(Transform::from_translation(Vec3::from_array(at)).with_rotation(rotation));
    let count = mesh.count_vertices();
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![finish.colour(); count]);
    mesh
}

/// A box; `tilt` pitches it about the model's X axis (grips, magazines).
fn boxed(size: [f32; 3], at: [f32; 3], tilt: f32, finish: Finish) -> Mesh {
    part(
        Cuboid::new(size[0], size[1], size[2]),
        at,
        Quat::from_rotation_x(tilt),
        finish,
    )
}

/// A cylinder along the barrel axis.
fn tube(radius: f32, length: f32, at: [f32; 3], finish: Finish) -> Mesh {
    part(
        Cylinder::new(radius, length).mesh().resolution(12),
        at,
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        finish,
    )
}

/// Parts of a class model: the grip is at the origin, the barrel points to -Z.
/// Neutral generic shapes (§9: no real brands), sized like their classes.
#[allow(clippy::too_many_lines, reason = "one table of part dimensions")]
pub(crate) fn parts(id: &str) -> Vec<Mesh> {
    use Finish::{Olive, Polymer, Steel, Wood};
    let handgun = |scale: f32| -> Vec<Mesh> {
        let s = |v: [f32; 3]| v.map(|x| x * scale);
        vec![
            // Slide with sights and muzzle.
            boxed(s([0.03, 0.032, 0.19]), s([0.0, 0.055, -0.06]), 0.0, Steel),
            boxed(
                s([0.005, 0.007, 0.005]),
                s([0.0, 0.074, -0.148]),
                0.0,
                Steel,
            ),
            boxed(s([0.022, 0.007, 0.007]), s([0.0, 0.074, 0.028]), 0.0, Steel),
            tube(
                0.006 * scale,
                0.012 * scale,
                s([0.0, 0.055, -0.152]),
                Polymer,
            ),
            // Frame, dust cover and trigger guard.
            boxed(
                s([0.027, 0.02, 0.14]),
                s([0.0, 0.031, -0.055]),
                0.0,
                Polymer,
            ),
            boxed(
                s([0.01, 0.006, 0.05]),
                s([0.0, -0.002, -0.045]),
                0.0,
                Polymer,
            ),
            boxed(s([0.01, 0.028, 0.006]), s([0.0, 0.01, -0.07]), 0.0, Polymer),
            boxed(
                s([0.004, 0.018, 0.006]),
                s([0.0, 0.012, -0.045]),
                0.25,
                Steel,
            ),
            // Grip, raked back like a real handgun.
            boxed(
                s([0.029, 0.11, 0.046]),
                s([0.0, -0.022, 0.012]),
                -0.22,
                Polymer,
            ),
            boxed(
                s([0.024, 0.008, 0.04]),
                s([0.0, -0.078, 0.025]),
                -0.22,
                Steel,
            ),
        ]
    };
    match id {
        "pistol" => handgun(1.0),
        "heavy_pistol" => handgun(1.18),
        "compact" => vec![
            boxed([0.045, 0.065, 0.28], [0.0, 0.05, -0.08], 0.0, Steel),
            tube(0.01, 0.1, [0.0, 0.055, -0.27], Steel),
            tube(0.015, 0.03, [0.0, 0.055, -0.33], Polymer),
            boxed([0.005, 0.03, 0.008], [0.0, 0.092, -0.2], 0.0, Steel),
            boxed([0.026, 0.02, 0.02], [0.0, 0.09, 0.03], 0.0, Steel),
            boxed([0.05, 0.05, 0.13], [0.0, 0.035, -0.17], 0.0, Polymer),
            boxed([0.028, 0.17, 0.035], [0.0, -0.065, -0.12], 0.1, Polymer),
            boxed([0.03, 0.1, 0.04], [0.0, -0.025, 0.02], -0.25, Polymer),
            boxed([0.01, 0.006, 0.06], [0.0, 0.0, -0.04], 0.0, Polymer),
            // Folding wire stock.
            boxed([0.012, 0.012, 0.22], [0.0, 0.065, 0.17], 0.0, Steel),
            boxed([0.012, 0.012, 0.22], [0.0, 0.025, 0.17], 0.0, Steel),
            boxed([0.03, 0.07, 0.014], [0.0, 0.045, 0.285], 0.0, Polymer),
        ],
        "shotgun" => vec![
            boxed([0.05, 0.07, 0.25], [0.0, 0.05, -0.04], 0.0, Steel),
            tube(0.012, 0.5, [0.0, 0.077, -0.41], Steel),
            tube(0.012, 0.42, [0.0, 0.045, -0.37], Steel),
            boxed([0.05, 0.05, 0.17], [0.0, 0.045, -0.33], 0.0, Wood),
            boxed([0.004, 0.006, 0.004], [0.0, 0.092, -0.655], 0.0, Steel),
            boxed([0.01, 0.006, 0.06], [0.0, 0.003, -0.02], 0.0, Steel),
            // Wooden stock with the grip and drop at the comb.
            boxed([0.036, 0.08, 0.08], [0.0, -0.01, 0.1], -0.35, Wood),
            boxed([0.042, 0.09, 0.3], [0.0, 0.0, 0.26], 0.12, Wood),
            boxed([0.046, 0.12, 0.02], [0.0, -0.02, 0.41], 0.12, Polymer),
        ],
        "rifle" => vec![
            // Receiver, top cover and rear sight.
            boxed([0.05, 0.07, 0.36], [0.0, 0.05, -0.1], 0.0, Steel),
            boxed([0.046, 0.02, 0.3], [0.0, 0.093, -0.08], 0.0, Steel),
            boxed([0.03, 0.016, 0.03], [0.0, 0.1, -0.24], 0.0, Steel),
            // Handguard, gas tube, barrel, front sight and muzzle device.
            boxed([0.056, 0.06, 0.2], [0.0, 0.045, -0.37], 0.0, Polymer),
            tube(0.011, 0.2, [0.0, 0.093, -0.37], Steel),
            tube(0.011, 0.3, [0.0, 0.055, -0.56], Steel),
            boxed([0.006, 0.05, 0.012], [0.0, 0.085, -0.62], 0.0, Steel),
            tube(0.016, 0.07, [0.0, 0.055, -0.74], Steel),
            // Curved magazine in two segments, grip and trigger guard.
            boxed([0.03, 0.11, 0.065], [0.0, -0.035, -0.17], 0.22, Polymer),
            boxed([0.03, 0.1, 0.062], [0.0, -0.125, -0.13], 0.48, Polymer),
            boxed([0.03, 0.1, 0.04], [0.0, -0.03, 0.0], -0.3, Polymer),
            boxed([0.009, 0.006, 0.07], [0.0, 0.0, -0.06], 0.0, Steel),
            // Stock and butt plate.
            boxed([0.04, 0.075, 0.26], [0.0, 0.035, 0.21], 0.06, Polymer),
            boxed([0.044, 0.12, 0.02], [0.0, 0.02, 0.345], 0.0, Polymer),
        ],
        "scoped" => vec![
            boxed([0.045, 0.06, 0.3], [0.0, 0.05, -0.06], 0.0, Steel),
            boxed([0.05, 0.055, 0.5], [0.0, 0.03, -0.17], 0.0, Olive),
            tube(0.012, 0.62, [0.0, 0.058, -0.6], Steel),
            tube(0.018, 0.07, [0.0, 0.058, -0.94], Steel),
            // Scope: tube, objective bell, eyepiece and two rings.
            tube(0.017, 0.3, [0.0, 0.118, -0.1], Polymer),
            tube(0.026, 0.08, [0.0, 0.118, -0.28], Polymer),
            tube(0.021, 0.06, [0.0, 0.118, 0.07], Polymer),
            boxed([0.022, 0.035, 0.016], [0.0, 0.09, -0.17], 0.0, Steel),
            boxed([0.022, 0.035, 0.016], [0.0, 0.09, -0.02], 0.0, Steel),
            // Bolt handle, magazine and the composite stock.
            boxed([0.05, 0.01, 0.012], [0.03, 0.062, 0.03], 0.0, Steel),
            tube(0.009, 0.012, [0.055, 0.062, 0.03], Steel),
            boxed([0.03, 0.05, 0.07], [0.0, -0.015, -0.12], 0.0, Polymer),
            boxed([0.009, 0.006, 0.06], [0.0, 0.0, -0.05], 0.0, Steel),
            boxed([0.036, 0.09, 0.045], [0.0, -0.02, 0.01], -0.35, Olive),
            boxed([0.045, 0.1, 0.28], [0.0, 0.025, 0.24], 0.0, Olive),
            boxed([0.04, 0.026, 0.14], [0.0, 0.085, 0.27], 0.0, Olive),
            boxed([0.048, 0.12, 0.02], [0.0, 0.02, 0.39], 0.0, Polymer),
        ],
        _ => Vec::new(),
    }
}

/// Grip of the raised weapon for a capsule centre and view yaw: at the right
/// shoulder, just behind the server's muzzle point (centre + 0.52 up, 0.22
/// right, 0.55 forward).
pub(crate) fn raised_grip(centre: Vec3, yaw: f32) -> Vec3 {
    let turn = Quat::from_rotation_y(yaw);
    centre + Vec3::Y * 0.45 + turn * Vec3::X * 0.13 + turn * Vec3::NEG_Z * 0.15
}

/// Shoulder turn of the stance (see `ArmTarget::torso_yaw`): a raised long
/// gun is fired bladed, the left shoulder forward; a pistol square-on.
pub(crate) fn stance_yaw(id: &str, raise: f32) -> f32 {
    if long_gun(id) {
        0.25 + 0.35 * raise.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One merged mesh for a class, or `None` for fists and unknown items.
pub(crate) fn model(id: &str) -> Option<Mesh> {
    let mut parts = parts(id).into_iter();
    let mut merged = parts.next()?;
    for part in parts {
        merged.merge(&part).ok()?;
    }
    Some(merged)
}

/// Above this horizontal speed the character is sprinting (halfway between
/// run 4.0 and sprint 6.5 m/s, as on the server).
const SPRINT_PACE: f32 = 5.25;

/// The line from the shoulder to the nominal muzzle (the server's geometry)
/// meets an obstacle. `first_hit` returns the distance to the first contact
/// along a segment, if any.
pub(crate) fn barrel_obstructed(
    centre: Vec3,
    yaw: f32,
    first_hit: impl Fn(Vec3, Vec3) -> Option<f32>,
) -> bool {
    let turn = Quat::from_rotation_y(yaw);
    let shoulder = centre + Vec3::Y * 0.52;
    let muzzle = shoulder + turn * Vec3::X * 0.22 + turn * Vec3::NEG_Z * 0.55;
    let length = shoulder.distance(muzzle);
    first_hit(shoulder, muzzle).is_some_and(|distance| distance < length - 0.02)
}

/// Right wrist relative to the grip, in the weapon frame (barrel along -Z).
const RIGHT_WRIST: Vec3 = Vec3::new(0.0, -0.04, 0.07);

/// Left wrist relative to the grip: under the handguard of a long gun, or
/// cupping the right hand on a pistol.
pub(crate) fn left_wrist(id: &str) -> Vec3 {
    match id {
        "compact" => Vec3::new(0.0, -0.05, -0.2),
        "shotgun" => Vec3::new(0.0, -0.04, -0.3),
        "rifle" => Vec3::new(0.0, -0.05, -0.28),
        "scoped" => Vec3::new(0.0, -0.05, -0.3),
        _ => Vec3::new(-0.05, -0.06, 0.05),
    }
}

/// Low-ready hold for a capsule centre and body yaw. A long gun is carried
/// across the chest, muzzle forward-left and down, both hands on it; a pistol
/// points at the ground in front of the body.
pub(crate) fn low_ready(id: &str, centre: Vec3, body_yaw: f32) -> Transform {
    let turn = Quat::from_rotation_y(body_yaw);
    if long_gun(id) {
        Transform::from_translation(
            centre + Vec3::Y * 0.24 + turn * Vec3::X * 0.15 + turn * Vec3::NEG_Z * 0.22,
        )
        .with_rotation(turn * Quat::from_rotation_y(0.38) * Quat::from_rotation_x(-0.5))
    } else {
        Transform::from_translation(
            centre + Vec3::Y * 0.06 + turn * Vec3::X * 0.14 + turn * Vec3::NEG_Z * 0.3,
        )
        .with_rotation(turn * Quat::from_rotation_x(-0.95))
    }
}

/// Aimed hold: a long gun's stock at the right shoulder, a pistol on
/// outstretched arms in front of the chest (isosceles stance).
pub(crate) fn raised_pose(id: &str, centre: Vec3, yaw: f32, pitch: f32) -> Transform {
    let turn = Quat::from_rotation_y(yaw);
    let grip = if long_gun(id) {
        raised_grip(centre, yaw)
    } else {
        centre + Vec3::Y * 0.48 + turn * Vec3::X * 0.06 + turn * Vec3::NEG_Z * 0.42
    };
    Transform::from_translation(grip).with_rotation(turn * Quat::from_rotation_x(pitch))
}

/// How hard a class's recoil shoves the held weapon (visible recoil, §9:
/// pistol short flip, heavy pistol strong, shotgun and scoped rifle hard).
pub(crate) fn kick_scale(id: &str) -> f32 {
    match id {
        "pistol" => 0.8,
        "heavy_pistol" => 1.5,
        "compact" => 0.55,
        "rifle" => 0.75,
        "shotgun" => 1.6,
        "scoped" => 1.8,
        _ => 0.0,
    }
}

/// Visible recoil and step bob on a third-person hold: the weapon is pushed
/// back along the barrel and its muzzle flips up, then settles as `kick`
/// decays; the arms follow it through IK.
pub(crate) fn with_motion(
    pose: Transform,
    id: &str,
    kick: f32,
    bob: f32,
    walking: f32,
) -> Transform {
    let kick = kick.clamp(0.0, 1.0) * kick_scale(id);
    let barrel = pose.rotation * Vec3::NEG_Z;
    let lift = Vec3::Y * 0.012 * (2.0 * bob).sin() * walking.clamp(0.0, 1.5);
    Transform::from_translation(pose.translation - barrel * 0.07 * kick + lift)
        .with_rotation(pose.rotation * Quat::from_rotation_x(0.2 * kick))
}

/// The shoulders rock back with a shot, harder for heavy classes; the arms
/// stay on the weapon because the rock comes before the arm IK.
pub(crate) fn chest_rock(id: &str, body_yaw: f32, kick: f32) -> Vec3 {
    let right = Quat::from_rotation_y(body_yaw) * Vec3::X;
    right * 0.07 * kick.clamp(0.0, 1.0) * kick_scale(id)
}

/// Seconds a weapon takes to come out of the holster or off the back.
const DRAW_SECONDS: f32 = 0.35;

/// The class is carried on the back (long guns) rather than in the holster.
pub(crate) fn long_gun(id: &str) -> bool {
    matches!(id, "compact" | "shotgun" | "rifle" | "scoped")
}

/// Where a stored weapon rides on the body, for a capsule centre and body yaw:
/// pistols in a right-hip holster barrel down, long guns diagonally across
/// the back barrel up. `slot` separates several long guns.
pub(crate) fn carry_pose(id: &str, centre: Vec3, body_yaw: f32, slot: usize) -> Transform {
    let turn = Quat::from_rotation_y(body_yaw);
    let right = turn * Vec3::X;
    let back = turn * Vec3::Z;
    if long_gun(id) {
        let offset = slot as f32 * 0.05;
        Transform::from_translation(centre + Vec3::Y * 0.25 + back * (0.16 + offset) - right * 0.05)
            .with_rotation(
                turn * Quat::from_rotation_z(0.55)
                    * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            )
    } else {
        Transform::from_translation(centre - Vec3::Y * 0.05 + right * 0.24)
            .with_rotation(turn * Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2))
    }
}

fn static_id(id: &str) -> Option<&'static str> {
    Some(match id {
        "pistol" => "pistol",
        "heavy_pistol" => "heavy_pistol",
        "compact" => "compact",
        "shotgun" => "shotgun",
        "rifle" => "rifle",
        "scoped" => "scoped",
        _ => return None,
    })
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "placement reads the feed, input, character, bones and models together"
)]
fn place_weapon(
    mut commands: Commands,
    world: Res<ClientWorld>,
    input: Option<Res<InputRuntime>>,
    time: Res<Time>,
    mut held: ResMut<HeldWeapon>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    characters: Query<&CharacterVisual>,
    children: Query<&Children>,
    names: Query<&Name>,
    mut transforms: Query<(&mut Transform, &mut GlobalTransform, &mut Visibility)>,
    zoom: Res<super::scene::AimZoom>,
    mut arm_targets: ResMut<oren_characters::view::ArmTargets>,
    cameras: Query<Entity, With<crate::arena_view::FollowCamera>>,
    obstacles: (
        Res<oren_characters::view::SurfaceScene>,
        crate::map_view::MapCameraQuery,
    ),
) {
    let held = &mut *held;
    let dt = time.delta_secs().clamp(0.0, 0.25);
    let active = world
        .weapons
        .state
        .as_ref()
        .map(|state| state.weapon.as_str())
        .filter(|id| *id != "fists");
    let owned: Vec<&str> = world
        .weapons
        .state
        .as_ref()
        .map(|state| {
            state
                .owned
                .iter()
                .map(String::as_str)
                .filter(|id| *id != "fists")
                .collect()
        })
        .unwrap_or_default();
    let identity = world.identity.as_ref();
    let local = identity.map(|identity| identity.entity);
    let model_entity = local.and_then(|id| {
        characters
            .iter()
            .find(|character| character.id() == id)
            .and_then(CharacterVisual::active_model)
    });
    let snapshot = world.snapshots.latest();
    let player = local.and_then(|id| {
        snapshot.and_then(|snapshot| {
            snapshot
                .players
                .iter()
                .find(|player| player.identity.entity == id)
        })
    });
    let seated = identity.is_some_and(|identity| {
        snapshot.is_some_and(|snapshot| {
            snapshot
                .vehicles
                .iter()
                .any(|car| car.occupants.contains(&Some(identity.player)))
        })
    });

    // Hand bone, searched once per character model.
    if held.hand.map(|(model, _)| Some(model)) != Some(model_entity) {
        held.hand = model_entity.and_then(|model| {
            let mut pending = vec![model];
            for _ in 0..4_096 {
                let entity = pending.pop()?;
                if names.get(entity).is_ok_and(|name| {
                    HAND_BONES
                        .iter()
                        .any(|bone| name.as_str().eq_ignore_ascii_case(bone))
                }) {
                    return Some((model, entity));
                }
                if let Ok(list) = children.get(entity) {
                    pending.extend(list.iter());
                }
            }
            None
        });
    }

    if world.weapons.shots_seen != held.shots_seen {
        held.shots_seen = world.weapons.shots_seen;
        held.last_shot = Some(Instant::now());
        held.kick = 1.0;
    }
    // A new active weapon comes out of its holster over DRAW_SECONDS.
    if held.active != active.and_then(static_id) {
        held.active = active.and_then(static_id);
        held.draw = 0.0;
    }
    held.draw = (held.draw + dt / DRAW_SECONDS).min(1.0);
    let aiming = input.as_ref().is_some_and(|input| input.aiming());
    let recently_fired = held
        .last_shot
        .is_some_and(|at| at.elapsed() < RAISED_AFTER_SHOT);
    // A barrel pushed against a wall is lowered even while aiming (§9).
    let barrel_blocked = player.is_some_and(|player| {
        barrel_obstructed(
            Vec3::from_array(player.position),
            input
                .as_ref()
                .map_or(player.body_yaw, |input| input.view_yaw),
            |from, to| {
                let (dynamic, city) = &obstacles;
                let length = from.distance(to);
                let direction = (to - from) / length.max(1e-4);
                let near = city.clip(from, to).map(|bound| bound.distance());
                let body = match dynamic.query_camera(from, direction, length) {
                    Ok(oren_characters::view::SurfaceQuery::Hit(hit)) => Some(hit.distance),
                    Ok(oren_characters::view::SurfaceQuery::Blocked(hit)) => Some(hit.distance),
                    _ => None,
                };
                near.into_iter().chain(body).reduce(f32::min)
            },
        )
    });
    // In a sprint the weapon is carried low until aim or the trigger stops it.
    let sprinting = !aiming
        && player.is_some_and(|player| player.velocity[0].hypot(player.velocity[2]) > SPRINT_PACE);
    let target = if barrel_blocked {
        0.0
    } else if aiming || (recently_fired && !sprinting) {
        1.0
    } else {
        0.0
    };
    let rate = (dt / 0.18).clamp(0.0, 1.0);
    held.raise += (target - held.raise) * rate;

    let hand_position = held.hand.and_then(|(_, bone)| {
        transforms
            .get(bone)
            .ok()
            .map(|(_, global, _)| global.translation())
    });
    let (yaw, pitch) = input
        .as_ref()
        .map_or((0.0, 0.0), |input| (input.view_yaw, input.view_pitch));
    let scoped = super::scene::scoped_view(&world, zoom.factor);

    // Eye view: the follow camera sits in the head.
    let eye_camera = input
        .as_ref()
        .filter(|input| input.first_person_requested())
        .and_then(|_| cameras.iter().next())
        .and_then(|camera| {
            transforms
                .get(camera)
                .ok()
                .map(|(_, global, _)| global.compute_transform())
        })
        .filter(|camera| {
            player.is_some_and(|player| {
                camera
                    .translation
                    .distance(Vec3::from_array(player.position))
                    < 1.0
            })
        });
    let horizontal_speed =
        player.map_or(0.0, |player| player.velocity[0].hypot(player.velocity[2]));
    held.bob_phase = (held.bob_phase + dt * horizontal_speed * 4.2) % std::f32::consts::TAU;
    if let Some((last_yaw, last_pitch)) = held.last_view {
        let turn = Vec2::new(
            (yaw - last_yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI,
            pitch - last_pitch,
        );
        // The weapon trails a fast turn and settles back.
        held.sway = (held.sway + turn * 0.35).clamp(Vec2::splat(-0.08), Vec2::splat(0.08));
    }
    held.sway *= (1.0 - dt * 10.0).clamp(0.0, 1.0);
    held.last_view = Some((yaw, pitch));
    held.kick *= (1.0 - dt * 12.0).clamp(0.0, 1.0);

    let mut placements: Vec<(&'static str, Transform)> = Vec::new();
    let mut arm_target = None;
    if let (Some(player), false, Some(_)) = (player, seated, model_entity) {
        let centre = Vec3::from_array(player.position);
        let mut long_slot = 0;
        for id in &owned {
            let Some(id) = static_id(id) else {
                continue;
            };
            let carry = carry_pose(id, centre, player.body_yaw, long_slot);
            if long_gun(id) {
                long_slot += 1;
            }
            if Some(id) == held.active {
                // Through the scope the rifle is out of view.
                if scoped {
                    continue;
                }
                if hand_position.is_none() {
                    continue;
                }
                // Raised, the weapon sits at the shoulder where the server
                // fires from; at rest it is held low in front of the body.
                // Both anchors follow the body, never the hand: the arms reach
                // for the weapon (IK), so the two cannot chase each other.
                let low = low_ready(id, centre, player.body_yaw);
                let raised = raised_pose(id, centre, yaw, pitch);
                let hold = Transform::from_translation(
                    low.translation.lerp(raised.translation, held.raise),
                )
                .with_rotation(low.rotation.slerp(raised.rotation, held.raise));
                let walking = horizontal_speed / 4.0 * (1.0 - 0.7 * held.raise);
                let third_person = with_motion(hold, id, held.kick, held.bob_phase, walking);
                // From the eyes the weapon is a viewmodel in front of the camera.
                let in_hand = match eye_camera {
                    Some(camera) => viewmodel(
                        camera,
                        id,
                        held.raise,
                        ViewmodelMotion {
                            bob: held.bob_phase,
                            speed: horizontal_speed,
                            sway: held.sway,
                            kick: held.kick,
                        },
                    ),
                    None => third_person,
                };
                let t = held.draw * held.draw * (3.0 - 2.0 * held.draw);
                let placed =
                    Transform::from_translation(carry.translation.lerp(in_hand.translation, t))
                        .with_rotation(carry.rotation.slerp(in_hand.rotation, t));
                arm_target = Some(oren_characters::view::ArmTarget {
                    right: placed.translation + placed.rotation * RIGHT_WRIST,
                    left: Some(placed.translation + placed.rotation * left_wrist(id)),
                    weight: t,
                    torso_yaw: stance_yaw(id, held.raise),
                    chest_rock: chest_rock(id, player.body_yaw, held.kick),
                    grip: 1.0,
                });
                placements.push((id, placed));
            } else {
                placements.push((id, carry));
            }
        }
    }

    if let Some(id) = local {
        match arm_target {
            Some(target) => {
                arm_targets.0.insert(id, target);
            }
            None => {
                arm_targets.0.remove(&id);
            }
        }
    }

    let mut shown = Vec::new();
    for (id, placement) in placements {
        let entity = match held.models.iter().find(|(model, _)| *model == id) {
            Some((_, entity)) => *entity,
            None => {
                let Some(mesh) = model(id) else {
                    continue;
                };
                let entity = commands
                    .spawn((
                        Mesh3d(meshes.add(mesh)),
                        MeshMaterial3d(materials.add(StandardMaterial {
                            base_color: Color::WHITE,
                            metallic: 0.35,
                            perceptual_roughness: 0.55,
                            ..default()
                        })),
                        placement,
                        Visibility::Hidden,
                        Name::new("held-weapon"),
                    ))
                    .id();
                held.models.push((id, entity));
                entity
            }
        };
        if let Ok((mut transform, mut global, mut visibility)) = transforms.get_mut(entity) {
            *transform = placement;
            *global = GlobalTransform::from(placement);
            *visibility = Visibility::Visible;
        }
        // Stored weapons carry their own name for the scenario evidence.
        if Some(id) != held.active
            && let Ok(mut command) = commands.get_entity(entity)
        {
            command.insert(Name::new("carried-weapon"));
        } else if let Ok(mut command) = commands.get_entity(entity) {
            command.insert(Name::new("held-weapon"));
        }
        shown.push(entity);
    }
    for (_, entity) in &held.models {
        if !shown.contains(entity)
            && let Ok((_, _, mut visibility)) = transforms.get_mut(*entity)
        {
            *visibility = Visibility::Hidden;
        }
    }
}
