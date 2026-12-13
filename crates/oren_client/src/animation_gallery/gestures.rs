//! Connection-local gesture playback. Only the server can issue a request.
//! CharacterPlayback keeps running during gestures, including its posture and air clocks.
use super::Gallery;
use crate::{
    appearance_ui::AppearanceEditor,
    client_input::{InputRuntime, controls_are_neutral},
    replication::ClientWorld,
};
use bevy::prelude::*;
use oren_characters::{
    animation::Layer,
    view::{
        CharacterAssets, CharacterVisual, LayerOverride, LayerOverrides, LayerSample, RaisedHands,
    },
};
use oren_shared::{ClientUiEffect, Gesture, PlayerInput, PlayerSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureRequest {
    Play(Gesture),
    Speech { start: u64, end: u64 },
    Stop,
    Preview,
}

impl GestureRequest {
    pub(crate) fn from_effect(effect: ClientUiEffect) -> Option<Self> {
        match effect {
            ClientUiEffect::PlayGesture(gesture) => Some(Self::Play(gesture)),
            ClientUiEffect::StopGesture => Some(Self::Stop),
            ClientUiEffect::OpenAnimationTest => Some(Self::Preview),
            _ => None,
        }
    }

    pub(crate) fn is_speech(self) -> bool {
        matches!(self, Self::Speech { .. })
    }
}

/// A marker explicitly reserves only the layer requests created by this system.
#[derive(Component, Clone, Copy)]
pub(super) struct Playing {
    request: GestureRequest,
    model: Entity,
    origin: Vec3,
    elapsed: f32,
    clip: &'static str,
}

impl Playing {
    fn permitted(&self, actor: &PlayerSnapshot, input: &PlayerInput, model: Entity) -> bool {
        if actor.health <= 0.0
            || !actor.grounded
            || actor.crouched
            || self.model != model
            || input.jump
            || input.interact
            || input.aim
            || input.fire
            || input.reload
        {
            return false;
        }
        self.request.is_speech()
            || (controls_are_neutral(input)
                && actor.velocity[0].hypot(actor.velocity[2]) < 0.25
                && Vec3::from_array(actor.position).distance(self.origin) < 0.4)
    }
}

struct Pose {
    clip: &'static str,
    sample: Option<LayerSample>,
    hands: Option<RaisedHands>,
    upper_only: bool,
}

impl Pose {
    fn layers(&self) -> LayerOverrides {
        LayerOverrides(
            Layer::ALL
                .into_iter()
                .filter(|&layer| !self.upper_only || layer != Layer::Legs)
                .map(|layer| {
                    (
                        layer,
                        LayerOverride {
                            clip: self.clip.into(),
                            weight: 1.0,
                        },
                    )
                })
                .collect(),
        )
    }
}

fn pose(
    request: GestureRequest,
    seconds: f32,
    tick: u64,
    duration: impl Fn(&str) -> Option<f32>,
) -> Option<Pose> {
    let mut sample = None;
    let mut hands = None;
    let mut upper_only = false;
    let clip = match request {
        GestureRequest::Play(gesture) => match gesture {
            Gesture::Dance => "Dance_Loop",
            Gesture::Lean => "Idle_Rail_Loop",
            Gesture::FoldArms => "Idle_FoldArms_Loop",
            Gesture::Talk => "Idle_Talking_Loop",
            Gesture::Phone => "Idle_TalkingPhone_Loop",
            Gesture::Sit => {
                let clip = "Sitting_Enter";
                if seconds < duration(clip)? {
                    sample = Some(LayerSample { clip, seconds });
                    clip
                } else {
                    "Sitting_Idle_Loop"
                }
            }
            Gesture::Lie => {
                let clip = "LayToIdle";
                sample = Some(LayerSample {
                    clip,
                    seconds: (duration(clip)? - seconds).max(0.0),
                });
                clip
            }
            Gesture::Nod => {
                let clip = "Yes";
                if seconds >= duration(clip)? {
                    return None;
                }
                upper_only = true;
                sample = Some(LayerSample { clip, seconds });
                clip
            }
            Gesture::Wave | Gesture::HandsUp => {
                let wave = gesture == Gesture::Wave;
                if wave && seconds >= RaisedHands::WAVE_SECONDS {
                    return None;
                }
                hands = Some(RaisedHands { wave, seconds });
                upper_only = true;
                "Idle_Loop"
            }
        },
        GestureRequest::Speech { start, end } if (start..end).contains(&tick) => {
            upper_only = true;
            "Idle_Talking_Loop"
        }
        _ => return None,
    };
    Some(Pose {
        clip,
        sample,
        hands,
        upper_only,
    })
}

type Actors<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static CharacterVisual,
        Option<&'static Playing>,
        Option<&'static LayerOverrides>,
    ),
>;

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct Controls<'w> {
    connection: ResMut<'w, ClientWorld>,
    input: ResMut<'w, InputRuntime>,
    gallery: ResMut<'w, Gallery>,
    editor: Option<Res<'w, AppearanceEditor>>,
}

pub(super) fn drive(
    mut commands: Commands,
    mut controls: Controls,
    actors: Actors,
    assets: Res<CharacterAssets>,
    time: Res<Time>,
) {
    let pending = controls.connection.gesture.take();
    if pending.is_none() && !actors.iter().any(|(_, _, playing, _)| playing.is_some()) {
        return;
    }
    let id = controls.connection.identity.as_ref();
    let snapshot = controls.connection.snapshots.latest();
    let local = snapshot.and_then(|frame| {
        let id = id?;
        frame
            .players
            .iter()
            .find(|p| p.identity.entity == id.entity)
    });
    let seated = snapshot.zip(id).is_some_and(|(frame, id)| {
        frame
            .vehicles
            .iter()
            .any(|car| car.occupants.contains(&Some(id.player)))
    });
    let occupied =
        id.is_some_and(|id| {
            controls.connection.objects.iter().any(|object| {
                object.held_by(id.entity.get()) || object.occupied_by(id.entity.get())
            })
        });
    let available = !seated
        && !occupied
        && controls.connection.disconnected.is_none()
        && !controls.connection.free_camera
        && !controls.input.menu_open
        && !controls.input.settings_open
        && !controls.input.map_open
        && !controls.input.gallery_open
        && !controls.gallery.is_open()
        && controls.editor.as_ref().is_none_or(|editor| !editor.open);
    let intent = controls.input.last_sent.unwrap_or_default();
    let tick = snapshot.map_or(0, |frame| frame.tick);
    let mut preview = None;
    let mut wait = false;
    for (owner, visual, prior, layers) in &actors {
        let current = local.filter(|actor| actor.identity.entity == visual.id() && available);
        let mut entity = commands.entity(owner);
        let clear = |entity: &mut EntityCommands<'_>| {
            if prior.is_some() {
                entity.remove::<(Playing, LayerOverrides, RaisedHands, LayerSample)>();
            }
        };
        let Some(actor) = current else {
            clear(&mut entity);
            continue;
        };
        let Some(model) = visual.active_model().filter(|_| assets.ready()) else {
            wait = assets.failure().is_none();
            clear(&mut entity);
            continue;
        };
        if pending == Some(GestureRequest::Preview) {
            clear(&mut entity);
            preview = Some(owner);
            continue;
        }
        if pending == Some(GestureRequest::Stop) || (prior.is_none() && layers.is_some()) {
            clear(&mut entity);
            continue;
        }
        let request = pending.filter(|request| {
            !request.is_speech() || prior.is_none_or(|active| active.request.is_speech())
        });
        let mut playing = match (request, prior) {
            (Some(request), _) => Playing {
                request,
                model,
                origin: Vec3::from_array(actor.position),
                elapsed: 0.0,
                clip: "",
            },
            (_, Some(active)) => *active,
            _ => continue,
        };
        if !playing.permitted(actor, &intent, model) || visual.visible_skin() != Some(actor.skin) {
            clear(&mut entity);
            continue;
        }
        if let GestureRequest::Speech { start, .. } = playing.request
            && tick < start
        {
            wait = true;
            clear(&mut entity);
            continue;
        }
        let Some(pose) = pose(playing.request, playing.elapsed, tick, |name| {
            assets.clip_duration(name)
        }) else {
            clear(&mut entity);
            continue;
        };
        if playing.clip != pose.clip {
            entity.insert(pose.layers());
            playing.clip = pose.clip;
        }
        if let Some(sample) = pose.sample {
            entity.insert(sample);
        } else if prior
            .is_some_and(|active| matches!(active.clip, "Sitting_Enter" | "LayToIdle" | "Yes"))
        {
            entity.remove::<LayerSample>();
        }
        if let Some(hands) = pose.hands {
            entity.insert(hands);
        } else if prior.is_some_and(|active| active.clip == "Idle_Loop") {
            entity.remove::<RaisedHands>();
        }
        playing.elapsed += time.delta_secs().clamp(0.0, 0.1);
        entity.insert(playing);
    }
    if let Some(owner) = preview {
        controls.gallery.open(owner);
        controls.input.gallery_open = true;
    } else if wait {
        controls.connection.gesture = pending;
    }
}
