//! Both swim clips are in the verified universal animation bank. Drive them
//! on the canonical skeleton, then register the actual retargeted face against
//! the waterline. The owner transform remains the server's capsule centre.
use super::{
    AnimationPreview, CharacterAssets, CharacterPlayback, CharacterVisual,
    accessories::NativeFaceFit, models::ModelInstance,
};
use bevy::{
    animation::{AnimatedBy, graph::AnimationNodeIndex},
    prelude::*,
};
use oren_shared::{PlayerSnapshot, WaterMode};
use std::{collections::BTreeMap, f32::consts::TAU};

const IDLE: &str = "Swim_Idle_Loop";
const STROKE: &str = "Swim_Fwd_Loop";

fn smooth(t: f32) -> f32 {
    let a = t.clamp(0., 1.);
    a * a * (3. - 2. * a)
}

/// Interocular camera target, in world metres. The face starts descending
/// with the physical body, and only breaks the surface again on ascent.
/// Walking in water keeps the ordinary on-foot eye calculation.
pub fn swimming_eye(player: &PlayerSnapshot) -> Option<Vec3> {
    Some(Target::from_player(player)?.eye)
}

struct Target {
    eye: Vec3,
    forward: f32,
    cadence: f32,
    pitch: f32,
}

impl Target {
    fn from_player(player: &PlayerSnapshot) -> Option<Self> {
        let water = player.water?;
        if water.mode == WaterMode::Wading || player.health <= 0. {
            return None;
        }
        let center = Vec3::from_array(player.position);
        let velocity = Vec3::from_array(player.velocity);
        let horizontal = velocity.x.hypot(velocity.z);
        // The physical capsule's buoyant centre is 48 cm below the surface.
        // A dive reduces the vertical eye-to-centre distance as the body rolls
        // forward. Keep following the measured depth during resurfacing.
        let floating_center = water.surface_y - 0.48;
        let below = smooth((floating_center - center.y) / 0.44);
        let travel = smooth((horizontal - 0.07) / 1.20);
        let swim = match water.mode {
            WaterMode::Diving => below.max(smooth(velocity.y.abs() / 0.9)),
            _ => below,
        };
        let forward = travel.max(0.94 * swim);
        let reach = 0.105 + 0.345 * forward;
        let direction = Quat::from_rotation_y(player.body_yaw) * Vec3::NEG_Z;
        let mut eye = center + direction * reach;
        eye.y = (water.surface_y + 0.12).min(center.y + 0.60 - 0.46 * below);
        let pace = horizontal.hypot(velocity.y * 0.75);
        let pitch =
            (0.18 * travel) * (1. - swim) + swim * (-0.13 + 0.55 * velocity.y.clamp(-1., 1.));
        Some(Self {
            eye,
            forward,
            cadence: (0.63 + 0.25 * pace).clamp(0.63, 1.30),
            pitch,
        })
    }
}

type Nodes = BTreeMap<AnimationNodeIndex, (f32, f32, f32, bool, bool)>;

/// Clocks belong to the actor. A skin replacement inherits both steps of the
/// current stroke, while the normal ground and air clocks continue underneath.
#[derive(Default)]
pub(super) struct Playback {
    eye: Option<Vec3>,
    idle_time: f32,
    stroke_time: f32,
    forward: f32,
    pitch: f32,
}

impl Playback {
    pub(super) fn active(&self) -> bool {
        self.eye.is_some()
    }

    pub(super) fn apply(
        &mut self,
        player: &PlayerSnapshot,
        assets: &CharacterAssets,
        dt: f32,
        desired: &mut Nodes,
    ) {
        let Some(target) = Target::from_player(player) else {
            *self = Self::default();
            return;
        };
        let clip = |name| Some((assets.clip_node(name)?, assets.clip_duration(name)?));
        let (Some(idle), Some(stroke)) = (clip(IDLE), clip(STROKE)) else {
            *self = Self::default();
            return;
        };
        self.advance(target, dt, idle, stroke, desired);
    }

    fn advance(
        &mut self,
        target: Target,
        dt: f32,
        idle: (AnimationNodeIndex, f32),
        stroke: (AnimationNodeIndex, f32),
        desired: &mut Nodes,
    ) {
        let alpha = if self.active() {
            -(-dt * 8.).exp_m1()
        } else {
            1.
        };
        self.forward += (target.forward - self.forward) * alpha;
        self.pitch += (target.pitch - self.pitch) * alpha;
        self.idle_time = (self.idle_time + dt).rem_euclid(idle.1);
        self.stroke_time = (self.stroke_time + dt * target.cadence).rem_euclid(stroke.1);
        let wave = (TAU * self.idle_time / idle.1).cos() * (1. - self.forward)
            + (TAU * self.stroke_time / stroke.1).cos() * self.forward;
        self.eye = Some(target.eye + Vec3::Y * (0.016 * wave));
        // These are full-body clips. Leaving masked leg/arm clips playing
        // would blend running or falling back into underwater strokes.
        desired.clear();
        desired.insert(idle.0, (1. - self.forward, self.idle_time, 1., true, false));
        desired.insert(
            stroke.0,
            (self.forward, self.stroke_time, target.cadence, true, false),
        );
    }
}

pub(super) fn owns_pose(world: &World, owner: Entity) -> bool {
    world
        .get::<CharacterPlayback>(owner)
        .is_some_and(|state| state.swimming.active())
}

type Bones<'w, 's> = Query<'w, 's, (&'static Transform, &'static ChildOf), Without<ModelInstance>>;

fn model_point(bones: &Bones, model: Entity, mut joint: Entity, mut local: Vec3) -> Option<Vec3> {
    for _ in 0..32 {
        if joint == model {
            return local.is_finite().then_some(local);
        }
        let (transform, parent) = bones.get(joint).ok()?;
        local = transform.transform_point(local);
        joint = parent.parent();
    }
    None
}

type Swimmers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CharacterVisual,
        &'static CharacterPlayback,
        &'static Transform,
    ),
    (Without<ModelInstance>, Without<AnimationPreview>),
>;

pub(super) fn align(
    actors: Swimmers,
    mut models: Query<(&mut Transform, Option<&NativeFaceFit>), With<ModelInstance>>,
    bones: Bones,
    names: Query<(Entity, &Name, &AnimatedBy)>,
) {
    for (owner, actor, playback, root) in &actors {
        let water = &playback.swimming;
        let (Some(eye), Some(model)) = (water.eye, actor.active_model()) else {
            continue;
        };
        let Ok((mut transform, face)) = models.get_mut(model) else {
            continue;
        };
        let anchor = face
            .and_then(|fit| {
                let (joint, local) = fit.eye_anchor();
                model_point(&bones, model, joint, local)
            })
            .or_else(|| {
                // Shared development skins have the canonical Head but no
                // measured native eyewear attachment.
                names.iter().find_map(|(joint, name, animated)| {
                    if animated.0 != owner || name.as_str() != "Head" {
                        return None;
                    }
                    model_point(&bones, model, joint, Vec3::new(0., 0.072, 0.089))
                })
            });
        if let Some(anchor) = anchor {
            align_model(&mut transform, root, anchor, eye, water.pitch);
        }
    }
}

fn align_model(model: &mut Transform, root: &Transform, anchor: Vec3, eye: Vec3, pitch: f32) {
    let parent_eye = root.rotation.inverse() * (eye - root.translation) / root.scale;
    let rotation = Quat::from_rotation_x(pitch);
    let translation = parent_eye - rotation * (anchor * model.scale);
    if translation.is_finite() && rotation.is_finite() {
        model.rotation = rotation;
        model.translation = translation;
    }
}
