//! Model instances share asset handles but retain independent, authoritative playback.

use super::{
    CharacterAssets, CharacterMotionEvents, CharacterSeatFrame, CharacterSurfaceFrame,
    CharacterViewFrame, CharacterVisual, seating::SeatPelvis,
};
use crate::animation::{
    Layer, Role,
    air::{AirConfig, AirController, AirPresentation},
    library::PlaybackPolicy,
    locomotion::{self, MotionKey, PhaseController},
};
use bevy::{
    animation::{AnimatedBy, RepeatAnimation, graph::AnimationNodeIndex},
    ecs::system::SystemParam,
    prelude::*,
    world_serialization::WorldInstanceReady,
};
use oren_shared::skins::SkinId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Component)]
pub(super) struct ModelInstance {
    pub(super) owner: Entity,
    pub(super) skin: SkinId,
    height: f32,
    pub(super) bound: bool,
}

/// Explicit ownership handoff for the authored-library viewer.
#[derive(Component)]
pub struct AnimationPreview;

/// A masked authored action layered over locomotion.
#[derive(Clone, Debug)]
pub struct LayerOverride {
    /// Existing clip name, resolved in the verified library.
    pub clip: String,
    /// Desired contribution, clamped to zero through one.
    pub weight: f32,
}
/// Per-character requests; shared graph assets are never mutated by playback.
#[derive(Component, Default)]
pub struct LayerOverrides(pub BTreeMap<Layer, LayerOverride>);

/// One timed gesture may sample its own action nodes backwards or hold a pose.
/// The locomotion clocks and other active layers are not rewound.
#[derive(Component, Clone, Copy)]
pub struct LayerSample {
    /// Authorised source in the verified shared graph.
    pub clip: &'static str,
    /// Animation time in seconds, clamped to this clip's duration.
    pub seconds: f32,
}

struct FadingLayer {
    layer: Layer,
    weight: f32,
    elapsed: f32,
    duration: f32,
    policy: PlaybackPolicy,
}

/// Read-only logical action state; the actual Bevy node clock remains separately observable.
#[derive(Clone, Copy, Debug)]
pub struct LayerPlayback {
    /// Graph leaf whose actual native clock can be inspected separately.
    pub node: AnimationNodeIndex,
    /// Body section owned by this action.
    pub layer: Layer,
    /// Current contribution, including the remaining fade after cancellation.
    pub weight: f32,
    /// Source clock after applying the declared loop, endpoint or pose policy.
    pub elapsed_seconds: f32,
    /// Full duration of the loaded authored clip.
    pub duration_seconds: f32,
    /// Explicit playback policy from the validated source catalogue.
    pub policy: PlaybackPolicy,
}

/// Actual authored source clock, including a one-shot retained while its pose fades out.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct MotionClock {
    /// Real seconds played in this action, clamped for a one-shot.
    pub elapsed_seconds: f32,
    /// Current source sample in seconds; one-shots reach the exact final key.
    pub seek_seconds: f32,
    /// Duration read from the loaded animation asset.
    pub duration_seconds: f32,
    /// Source seconds played per real second.
    pub rate: f32,
    /// A one-shot has reached its last authored key without wrapping.
    pub complete: bool,
}

impl MotionClock {
    fn sample(role: Role, elapsed: f32, duration: f32, config: &AirConfig) -> Self {
        let span = config.duration(role).unwrap_or(duration).max(0.001);
        let looped = config.duration(role).is_none();
        let elapsed = if looped {
            elapsed.max(0.0)
        } else {
            elapsed.clamp(0.0, span)
        };
        let seek = if looped {
            elapsed.rem_euclid(duration)
        } else {
            elapsed / span * duration
        };
        Self {
            elapsed_seconds: elapsed,
            seek_seconds: seek.clamp(0.0, duration),
            duration_seconds: duration,
            rate: duration / span,
            complete: !looped && elapsed >= span,
        }
    }
}

/// Independent per-character state and observable normalized locomotion phase.
#[derive(Component, Default)]
pub struct CharacterPlayback {
    pub(super) swimming: super::swimming::Playback,
    controller: PhaseController,
    /// The same motion weights for the legs layer alone. Leaving the air for
    /// the ground the legs drop the flight pose at the ordinary rate (feet
    /// that stay in the in-air pose for 0.4 s glide along under a walking
    /// body); the rest of the body keeps the slow posture blend (a hand that
    /// left it at once jumped 17 cm).
    legs: PhaseController,
    seeks: BTreeMap<AnimationNodeIndex, f32>,
    clock: f32,
    frequency: f32,
    layers: BTreeMap<AnimationNodeIndex, FadingLayer>,
    air: AirController,
    motion_clocks: BTreeMap<Role, MotionClock>,
    seated: Option<AnimationNodeIndex>,
}
impl CharacterPlayback {
    /// Full-body authored node currently used for the live cabin pose.
    pub fn seat_animation(&self) -> Option<AnimationNodeIndex> {
        self.seated
    }

    /// Live and fading masked actions, without modifying their clocks or contribution.
    pub fn layer_states(&self) -> impl Iterator<Item = LayerPlayback> + '_ {
        self.layers.iter().map(|(&node, state)| LayerPlayback {
            node,
            layer: state.layer,
            weight: state.weight,
            elapsed_seconds: state.elapsed,
            duration_seconds: state.duration,
            policy: state.policy,
        })
    }
    /// Shared cycle phase, retained across direction, gait and skin changes.
    pub fn phase(&self) -> f32 {
        self.controller.phase
    }
    /// Current normalized motion contributions, including interrupted transitions.
    pub fn weights(&self) -> &BTreeMap<MotionKey, f32> {
        &self.controller.weights
    }
    /// The legs layer's motion contributions: the shared ones, except while
    /// leaving the air, when the legs drop the flight pose faster.
    pub fn legs_weights(&self) -> &BTreeMap<MotionKey, f32> {
        &self.legs.weights
    }
    /// Physical stride frequency in cycles per second.
    pub fn frequency(&self) -> f32 {
        self.frequency
    }
    /// Physical stage and the latest consumed authoritative transition.
    pub fn air(&self) -> &AirController {
        &self.air
    }
    /// Source timing for the current or fading airborne/landing action.
    pub fn motion_clock(&self, role: Role) -> Option<MotionClock> {
        self.motion_clocks.get(&role).copied()
    }
}

#[derive(SystemParam)]
pub(super) struct PlaybackContext<'w> {
    assets: Res<'w, CharacterAssets>,
    frame: Res<'w, CharacterViewFrame>,
    seats: Option<Res<'w, CharacterSeatFrame>>,
    definition: Option<Res<'w, crate::animation::Definition>>,
    time: Option<Res<'w, Time>>,
    motion_events: Res<'w, CharacterMotionEvents>,
    surfaces: Option<Res<'w, CharacterSurfaceFrame>>,
}

type PlaybackRoots<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut CharacterVisual,
        Option<&'static mut AnimationPlayer>,
        Option<&'static mut CharacterPlayback>,
        Option<&'static LayerOverrides>,
        Option<&'static LayerSample>,
        Option<&'static AnimationPreview>,
    ),
>;
type RevealRoots<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut CharacterVisual,
        Option<&'static Mesh3d>,
        Option<&'static MeshMaterial3d<StandardMaterial>>,
        &'static CharacterPlayback,
    ),
>;

pub(super) fn sync_models(
    mut commands: Commands,
    context: PlaybackContext,
    mut roots: PlaybackRoots,
    mut models: Query<(&ModelInstance, &mut Transform)>,
    server: Option<Res<AssetServer>>,
) {
    let PlaybackContext {
        assets,
        frame,
        seats,
        definition,
        time,
        motion_events,
        surfaces,
    } = context;
    let Some(graph) = assets.graph.as_ref() else {
        return;
    };
    let Some(definition) = definition else {
        return;
    };
    let stamp = surfaces.as_ref().and_then(|frame| frame.stamp);
    for (entity, mut visual, player, playback, overrides, sample, preview) in &mut roots {
        let Some(snapshot) = frame
            .0
            .iter()
            .find(|snapshot| snapshot.identity.entity == visual.id)
        else {
            continue;
        };
        let presentation = AirPresentation {
            grounded: snapshot.grounded,
            stamp,
        };
        let native = assets.native_skins.get(&snapshot.skin);
        let shared = assets.skins.get(&snapshot.skin);
        let height = native
            .map(super::supplied::NativeSkin::height)
            .or_else(|| shared.map(|skin| skin.height));
        let pending_skin = visual
            .pending_model
            .and_then(|model| models.get(model).ok().map(|(model, _)| model.skin));
        if (pending_skin != Some(snapshot.skin) || height.is_none())
            && let Some(pending) = visual.pending_model.take()
        {
            commands.entity(pending).despawn();
        }
        if height.is_none() && visual.active_model.is_none() {
            continue;
        }

        if player.is_none() {
            let mut initial = CharacterPlayback::default();
            initial.air.update_presented(
                &definition.air,
                presentation,
                snapshot.motion,
                motion_events.tick,
                motion_events
                    .events
                    .iter()
                    .filter(|(id, _)| *id == visual.id)
                    .map(|(_, event)| *event),
                0.0,
            );
            update_air_clocks(&mut initial, &assets, &definition.air, 0.0, None, 0);
            commands.entity(entity).insert((
                AnimationPlayer::default(),
                initial,
                AnimationGraphHandle(graph.clone()),
            ));
        }
        if let Some(height) = height
            && (visual.active_model.is_none() || visual.skin != snapshot.skin)
            && pending_skin != Some(snapshot.skin)
            && (native.is_none() || server.is_some())
        {
            if native.is_some_and(|skin| !skin.verify()) {
                continue;
            }
            let model = commands
                .spawn((
                    ModelInstance {
                        owner: entity,
                        skin: snapshot.skin,
                        height,
                        bound: false,
                    },
                    Transform::from_xyz(0.0, -visual.height * 0.5, 0.0)
                        .with_scale(Vec3::splat(visual.standing_height / height)),
                    Visibility::Hidden,
                    ChildOf(entity),
                ))
                .id();
            if let (Some(native), Some(server)) = (native, server.as_deref()) {
                super::supplied::spawn(&mut commands, &assets, model, entity, native, server);
            } else if let Some(shared) = shared {
                commands
                    .entity(model)
                    .insert(WorldAssetRoot(shared.scene.clone()));
            }
            visual.pending_model = Some(model);
        } else if visual.skin == snapshot.skin
            && visual.active_model.is_some()
            && let Some(pending) = visual.pending_model.take()
        {
            commands.entity(pending).despawn();
        }
        for model in [visual.active_model, visual.pending_model]
            .into_iter()
            .flatten()
        {
            if let Ok((instance, mut transform)) = models.get_mut(model) {
                if playback
                    .as_deref()
                    .is_some_and(|state| state.swimming.active())
                {
                    // The preceding water pose was aligned around the eyes
                    // after retargeting. The next evaluated pose starts neutral.
                    transform.rotation = Quat::IDENTITY;
                    transform.translation = Vec3::ZERO;
                }
                transform.translation.y = -visual.height * 0.5;
                transform.scale = Vec3::splat(visual.standing_height / instance.height);
            }
        }
        let (Some(mut player), Some(mut playback)) = (player, playback) else {
            continue;
        };
        if preview.is_some() {
            continue;
        }
        let seated = seats
            .as_ref()
            .is_some_and(|seats| seats.0.contains_key(&visual.id));
        if seated && let Some(node) = assets.clip_node("Sitting_Idle_Loop") {
            if playback.seated != Some(node) || player.animation(node).is_none() {
                *playback = CharacterPlayback {
                    seated: Some(node),
                    ..Default::default()
                };
                player.stop_all().play(node).repeat();
            }
            continue;
        }
        if let Some(node) = playback.seated.take() {
            player.stop(node);
        }
        let local = Quat::from_rotation_y(-snapshot.body_yaw) * Vec3::from_array(snapshot.velocity);
        let velocity = Vec2::new(local.x, local.z);
        let speed = velocity.length();
        let frame_dt = time.as_ref().map_or(1.0 / 60.0, |time| time.delta_secs());
        let dt = frame_dt.clamp(0.0, 0.1);
        let previous_role = playback.air.role();
        let previous_serial = playback.air.serial();
        playback.air.update_presented(
            &definition.air,
            presentation,
            snapshot.motion,
            motion_events.tick,
            motion_events
                .events
                .iter()
                .filter(|(id, _)| *id == visual.id)
                .map(|(_, event)| *event),
            frame_dt,
        );
        update_air_clocks(
            &mut playback,
            &assets,
            &definition.air,
            dt,
            previous_role,
            previous_serial,
        );
        let restarted_role = playback.air.role().filter(|role| {
            Some(*role) != previous_role || playback.air.serial() != previous_serial
        });
        // A landing on the run is carried by the gait (the in-place clip under a
        // running body slid its feet); from a standstill it is the clip alone.
        let gait_share = if playback.air.role() == Some(Role::JumpLand) {
            crate::animation::air::landing_gait_share(speed)
        } else {
            0.0
        };
        let targets = match playback.air.role() {
            None => locomotion::targets(&definition, true, snapshot.crouched, velocity),
            Some(Role::JumpLand) if gait_share > 0.0 => {
                let mut blended: BTreeMap<MotionKey, f32> =
                    locomotion::targets(&definition, true, snapshot.crouched, velocity)
                        .into_iter()
                        .map(|(key, weight)| (key, weight * gait_share))
                        .collect();
                blended.insert(MotionKey::Stationary(Role::JumpLand), 1.0 - gait_share);
                blended.retain(|_, weight| *weight > 0.0);
                blended
            }
            Some(role) => BTreeMap::from([(MotionKey::Stationary(role), 1.0)]),
        };
        // Crouching, rolling and a ledge departure can change the full posture.
        // Compare actual and requested weights so entry, exit and interruptions
        // settle smoothly without changing physical events or source clocks.
        let crouch_weight = |weights: &BTreeMap<MotionKey, f32>| {
            weights
                .iter()
                .filter_map(|(key, weight)| {
                    matches!(
                        key,
                        MotionKey::Stationary(Role::CrouchIdle)
                            | MotionKey::Directional {
                                gait: locomotion::Gait::Crouch,
                                ..
                            }
                    )
                    .then_some(*weight)
                })
                .sum::<f32>()
        };
        let crouch_changing = playback.air.role().is_none()
            && (crouch_weight(&targets) - crouch_weight(&playback.controller.weights)).abs()
                > 0.00001;
        let roll_key = MotionKey::Stationary(Role::Roll);
        let roll_changing = (targets.get(&roll_key).copied().unwrap_or(0.0)
            - playback
                .controller
                .weights
                .get(&roll_key)
                .copied()
                .unwrap_or(0.0))
        .abs()
            > 0.00001;
        let loop_key = MotionKey::Stationary(Role::JumpLoop);
        // A ledge can interrupt a directional planted gait. The authored
        // JumpStart-to-Loop seam belongs to a Jump event and keeps its own tempo.
        let ledge_changing = playback.air.role() == Some(Role::JumpLoop)
            && matches!(
                playback.air.last_change(),
                Some(oren_shared::MotionChange::Takeoff {
                    cause: oren_shared::TakeoffCause::Ledge,
                })
            )
            && (targets.get(&loop_key).copied().unwrap_or(0.0)
                - playback
                    .controller
                    .weights
                    .get(&loop_key)
                    .copied()
                    .unwrap_or(0.0))
            .abs()
                > 0.00001;
        let heading_changing = snapshot.grounded
            && playback.air.role().is_none()
            && base_heading_changing(&definition, &playback.controller.weights, &targets);
        // Leaving the air for the gait (a landing on the run is carried by it
        // at once) blends like a posture: from the flight pose straight into a
        // walk at the ordinary rate the hand moved 17 cm in one frame.
        let air_fading = (playback.air.role().is_none() || gait_share > 0.0)
            && playback.controller.weights.iter().any(|(key, weight)| {
                *weight > 0.00001
                    && matches!(
                        key,
                        MotionKey::Stationary(Role::JumpStart | Role::JumpLoop | Role::JumpLand)
                    )
            });
        let posture_changing =
            crouch_changing || roll_changing || ledge_changing || heading_changing || air_fading;
        let transition = if posture_changing {
            definition.posture_transition_seconds
        } else {
            definition.transition_seconds
        };
        let fast_legs =
            air_fading && !(crouch_changing || roll_changing || ledge_changing || heading_changing);
        let separate_legs = fast_legs
            || (!playback.legs.weights.is_empty()
                && playback.legs.weights != playback.controller.weights);
        if separate_legs {
            if playback.legs.weights.is_empty() {
                playback.legs = playback.controller.clone();
            }
            // A new action can end the faster leg fade before both layers
            // converge. Keep blending from the pose the legs actually rendered.
            let leg_transition = if fast_legs {
                definition.transition_seconds
            } else {
                transition
            };
            playback
                .legs
                .update(targets.clone(), dt, leg_transition, 0.0);
        }
        playback.controller.update(targets, dt, transition, 0.0);
        if !separate_legs {
            playback.legs = playback.controller.clone();
        }
        // Every fading source still advances on this shared phase. Projecting
        // only onto the latest velocity discards a perpendicular source from the
        // denominator while it can still dominate the rendered pose (8Hz entry).
        // Use the blended stride vector, bounded below by each source's own
        // contribution so opposite headings cannot cancel into a singularity.
        let (stride_vector, largest_stride) = playback
            .controller
            .weights
            .iter()
            .filter_map(|(key, weight)| {
                let MotionKey::Directional { sector, .. } = key else {
                    return None;
                };
                let motion = assets.motions.get(key)?;
                let length = weight * motion.natural_speed * motion.duration;
                let yaw = locomotion::sector_yaw(*sector);
                Some((Vec2::new(yaw.sin(), yaw.cos()) * length, length))
            })
            .fold(
                (Vec2::ZERO, 0.0_f32),
                |(vector, largest), (step, length)| (vector + step, largest.max(length)),
            );
        let stride = stride_vector.length().max(largest_stride);
        // The gait advances on the ground, also while it carries a landing: a
        // gait frozen through the landing showed a still stride under a body
        // still walking (feet sliding, then a planted foot left 0.65 m behind).
        let carried_landing = playback.air.role() == Some(Role::JumpLand)
            && crate::animation::air::landing_gait_share(speed) > 0.0;
        let frequency = if (playback.air.role().is_none() || carried_landing) && stride > 0.001 {
            let cadence_delta = playback
                .controller
                .weights
                .iter()
                .filter_map(|(key, weight)| {
                    let MotionKey::Directional { gait, .. } = key else {
                        return None;
                    };
                    if assets.motions.get(key)?.role == Role::Backward {
                        return None;
                    }
                    let cadence = match gait {
                        locomotion::Gait::Walk => definition.walking_cadence,
                        locomotion::Gait::Run | locomotion::Gait::Sprint => {
                            definition.running_cadence
                        }
                        locomotion::Gait::Crouch => 1.0,
                    };
                    Some((cadence - 1.0) * weight)
                })
                .sum::<f32>();
            let cadence = 1.0 + cadence_delta;
            (speed / stride * cadence).clamp(0.0, 8.0)
        } else {
            0.0
        };
        playback.controller.phase = (playback.controller.phase + frequency * dt).rem_euclid(1.0);
        playback.clock = (playback.clock + dt).rem_euclid(3600.0);
        playback.frequency = frequency;
        playback.seeks.clear();
        update_layers(&mut playback.layers, overrides, &assets, dt, &definition);
        if let Some(sample) = sample.filter(|sample| sample.seconds.is_finite()) {
            for layer in Layer::ALL {
                if let Some(node) = assets.layer_node(sample.clip, layer)
                    && let Some(state) = playback.layers.get_mut(&node)
                {
                    state.elapsed = sample.seconds.clamp(0.0, state.duration);
                }
            }
        }
        let mut desired = BTreeMap::<AnimationNodeIndex, (f32, f32, f32, bool, bool)>::new();
        let keys: BTreeSet<MotionKey> = playback
            .controller
            .weights
            .keys()
            .chain(playback.legs.weights.keys())
            .copied()
            .collect();
        for key in &keys {
            let Some(motion) = assets.motions.get(key) else {
                continue;
            };
            let weight = playback.controller.weights.get(key).copied().unwrap_or(0.0);
            let legs_weight = playback.legs.weights.get(key).copied().unwrap_or(0.0);
            let moving = matches!(key, MotionKey::Directional { .. });
            let clock = playback.motion_clock(motion.role);
            let looped = definition
                .binding(motion.role)
                .is_none_or(|binding| binding.looped);
            let seek = if moving {
                (playback.controller.phase + motion.phase_offset).rem_euclid(1.0) * motion.duration
            } else if let Some(clock) = clock {
                clock.seek_seconds
            } else {
                playback.clock.rem_euclid(motion.duration.max(0.001))
            };
            let rate = if moving {
                frequency * motion.duration
            } else if let Some(clock) = clock {
                clock.rate
            } else {
                1.0
            };
            for layer in Layer::ALL {
                let override_weight = playback
                    .layers
                    .values()
                    .filter(|state| state.layer == layer)
                    .map(|state| state.weight)
                    .sum::<f32>()
                    .clamp(0.0, 1.0);
                let weight = if layer == Layer::Legs {
                    legs_weight
                } else {
                    weight
                };
                desired.insert(
                    motion.nodes[layer as usize],
                    (
                        weight * (1.0 - override_weight),
                        seek,
                        rate,
                        looped,
                        restarted_role == Some(motion.role),
                    ),
                );
            }
        }
        for (&node, state) in &playback.layers {
            desired.insert(
                node,
                (
                    state.weight,
                    state.elapsed,
                    if state.policy == PlaybackPolicy::Pose {
                        0.0
                    } else {
                        1.0
                    },
                    state.policy == PlaybackPolicy::Loop,
                    false,
                ),
            );
        }
        playback.swimming.apply(snapshot, &assets, dt, &mut desired);
        let stopped: Vec<_> = player
            .playing_animations()
            .map(|(node, _)| *node)
            .filter(|node| !desired.contains_key(node))
            .collect();
        for node in stopped {
            player.stop(node);
        }
        for (node, (weight, seek, rate, looped, restart)) in desired {
            if weight <= 0.00001 {
                player.stop(node);
                continue;
            }
            let active = player.play(node);
            if restart {
                active.replay();
            }
            active
                .set_repeat(if looped {
                    RepeatAnimation::Forever
                } else {
                    RepeatAnimation::Never
                })
                .resume()
                .set_weight(weight)
                .set_speed(rate);
            playback.seeks.insert(node, seek);
        }
    }
}

fn update_air_clocks(
    playback: &mut CharacterPlayback,
    assets: &CharacterAssets,
    config: &AirConfig,
    dt: f32,
    previous_role: Option<Role>,
    previous_serial: u64,
) {
    for (&role, clock) in &mut playback.motion_clocks {
        *clock = MotionClock::sample(
            role,
            clock.elapsed_seconds + dt,
            clock.duration_seconds,
            config,
        );
    }
    let current = playback.air.role();
    let completed = previous_serial == playback.air.serial()
        && matches!(
            (previous_role, current),
            (Some(Role::JumpStart), Some(Role::JumpLoop))
                | (Some(Role::JumpLand | Role::Roll), None)
        );
    if completed
        && let Some(role) = previous_role
        && let Some(clock) = playback.motion_clocks.get_mut(&role)
        && let Some(span) = config.duration(role)
    {
        *clock = MotionClock::sample(role, span, clock.duration_seconds, config);
    }
    if let Some(role) = current
        && let Some(motion) = assets.motions.get(&MotionKey::Stationary(role))
        && motion.duration.is_finite()
        && motion.duration > 0.0
    {
        playback.motion_clocks.insert(
            role,
            MotionClock::sample(role, playback.air.elapsed(), motion.duration, config),
        );
    }
}

fn update_layers(
    states: &mut BTreeMap<AnimationNodeIndex, FadingLayer>,
    requests: Option<&LayerOverrides>,
    assets: &CharacterAssets,
    dt: f32,
    definition: &crate::animation::Definition,
) {
    let mut targets = BTreeMap::new();
    if let Some(requests) = requests {
        for (&layer, request) in &requests.0 {
            let Some(node) = assets.layer_node(&request.clip, layer) else {
                continue;
            };
            if !request.weight.is_finite() {
                continue;
            }
            let (Some(duration), Some(policy)) = (
                assets.clip_duration(&request.clip),
                assets.clip_policy(&request.clip),
            ) else {
                continue;
            };
            if !duration.is_finite()
                || duration < 0.0
                || (duration == 0.0 && policy != PlaybackPolicy::Pose)
            {
                continue;
            }
            targets.insert(
                node,
                (layer, request.weight.clamp(0.0, 1.0), duration, policy),
            );
        }
    }
    for (node, state) in states.iter_mut() {
        let alpha =
            -(-3.0 * dt / definition.layer_transition_seconds(state.layer).max(0.001)).exp_m1();
        let desired = targets.remove(node).map_or(0.0, |(_, weight, _, policy)| {
            state.policy = policy;
            weight
        });
        state.weight += (desired - state.weight) * alpha;
        // One-shot actions retain their final authored key throughout fade-out.
        state.elapsed = match state.policy {
            PlaybackPolicy::Loop => (state.elapsed + dt).rem_euclid(state.duration),
            PlaybackPolicy::OneShot => (state.elapsed + dt).min(state.duration),
            PlaybackPolicy::Pose => 0.0,
        };
    }
    for (node, (layer, weight, duration, policy)) in targets {
        let alpha = -(-3.0 * dt / definition.layer_transition_seconds(layer).max(0.001)).exp_m1();
        states.insert(
            node,
            FadingLayer {
                layer,
                weight: weight * alpha,
                elapsed: 0.0,
                duration,
                policy,
            },
        );
    }
    states.retain(|_, state| state.weight > 0.00001);
}

/// Blend changes of authored lower-body heading as posture transitions. Sources
/// with the same heading share one mass, so forward/backward motion and ordinary
/// gait changes retain their regular transition time. Action layers are separate.
fn base_heading_changing(
    definition: &crate::animation::Definition,
    current: &BTreeMap<MotionKey, f32>,
    targets: &BTreeMap<MotionKey, f32>,
) -> bool {
    use std::f32::consts::{PI, TAU};
    let mut groups: Vec<(f32, f32)> = Vec::new();
    for (sign, weights) in [(-1.0, current), (1.0, targets)] {
        for (key, weight) in weights {
            let heading = match *key {
                MotionKey::Stationary(role) => definition
                    .binding(role)
                    .map(|binding| binding.source_yaw_radians),
                MotionKey::Directional { gait, sector } => definition
                    .directions
                    .iter()
                    .find(|direction| direction.gait == gait && direction.sector == sector)
                    .and_then(|direction| {
                        definition.binding(direction.role).map(|binding| {
                            binding.source_yaw_radians + locomotion::sector_yaw(sector)
                                - direction.source_motion_yaw_radians
                        })
                    }),
            };
            let Some(heading) = heading else {
                continue;
            };
            let heading = (heading + PI).rem_euclid(TAU) - PI;
            if let Some((_, mass)) = groups
                .iter_mut()
                .find(|(old, _)| ((*old - heading + PI).rem_euclid(TAU) - PI).abs() < 0.0001)
            {
                *mass += sign * weight;
            } else {
                groups.push((heading, sign * weight));
            }
        }
    }
    groups.iter().any(|(_, mass)| mass.abs() > 0.00001)
}

/// Seek after Bevy advances clocks, preventing an extra frame of phase drift.
pub(super) fn synchronize_phase(
    mut players: Query<(&CharacterPlayback, &mut AnimationPlayer), Without<AnimationPreview>>,
) {
    for (playback, mut player) in &mut players {
        for (&node, &seek) in &playback.seeks {
            if let Some(active) = player.animation_mut(node) {
                active.set_seek_time(seek);
            }
        }
    }
}

pub(super) fn bind_model(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    assets: Res<CharacterAssets>,
    children: Query<&Children>,
    names: Query<&Name>,
    mut models: Query<&mut ModelInstance>,
) {
    let Ok(mut model) = models.get_mut(ready.entity) else {
        return;
    };
    let mut count = 0;
    for entity in children.iter_descendants(ready.entity) {
        if let Ok(name) = names.get(entity)
            && let Some(&target) = assets.targets.get(name.as_str())
        {
            commands
                .entity(entity)
                .insert((target, AnimatedBy(model.owner)));
            if name.as_str() == "pelvis" {
                commands.entity(ready.entity).insert(SeatPelvis(entity));
            }
            count += 1;
        }
    }
    model.bound = count == assets.targets.len();
    if !model.bound {
        warn!(
            "Скин {}: привязано {count}/{} костей",
            model.skin.get(),
            assets.targets.len()
        );
    }
}

pub(super) fn reveal_models(
    mut commands: Commands,
    mut roots: RevealRoots,
    mut models: Query<(&ModelInstance, &mut Visibility)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for (entity, mut visual, mesh, material, playback) in &mut roots {
        let Some(pending) = visual.pending_model else {
            continue;
        };
        let Ok((model, mut visibility)) = models.get_mut(pending) else {
            continue;
        };
        if !model.bound || (playback.seated.is_none() && playback.controller.weights.is_empty()) {
            continue;
        }
        *visibility = Visibility::Inherited;
        if let Some(previous) = visual.active_model.replace(pending) {
            commands.entity(previous).despawn();
        }
        visual.skin = model.skin;
        visual.pending_model = None;
        if let Some(mesh) = mesh {
            meshes.remove(mesh.0.id());
        }
        if let Some(material) = material {
            materials.remove(material.0.id());
        }
        commands
            .entity(entity)
            .remove::<(Mesh3d, MeshMaterial3d<StandardMaterial>)>();
    }
}
