//! Gameplay cues follow accepted changes, never the input that requested them.
use super::GameAudio;
use crate::{client_input::InputRuntime, replication::ClientWorld};
use bevy::prelude::*;
use dear_imgui_bevy::input::ImguiInputCapture;
use oren_audio::FeedbackCue as Cue;
use oren_characters::view::{CharacterMotionEvents, CharacterViewFrame};
use oren_interact::{Kind, Object, Support};
use oren_shared::{MotionChange, MotionTransition, NetId, TakeoffCause};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

struct State {
    last: Object,
    direction: i8,
}

impl State {
    fn new(last: Object) -> Self {
        Self { last, direction: 0 }
    }

    fn transition(&mut self, current: Object) -> Option<Cue> {
        let before = std::mem::replace(&mut self.last, current);
        if before.kind != current.kind || before.broken {
            self.direction = 0;
            return None;
        }
        if current.broken {
            return Some(Cue::Break);
        }
        if current.kind == Kind::Gate {
            let delta = current.open - before.open;
            if current.locked || current.blocked || delta.abs() < 0.0001 {
                return None;
            }
            let direction = if delta > 0. { 1 } else { -1 };
            return (std::mem::replace(&mut self.direction, direction) != direction).then_some(
                if delta > 0. {
                    Cue::GateOpen
                } else {
                    Cue::GateClose
                },
            );
        }
        let lift = match (before.support, current.support) {
            (Support::Ground, Support::Seated { .. }) => return Some(Cue::Sit),
            (Support::Seated { .. }, Support::Ground) => return Some(Cue::Stand),
            (Support::Ground | Support::Bed { .. }, Support::Held { .. }) => true,
            (Support::Held { .. }, Support::Ground | Support::Bed { .. }) => false,
            _ => return None,
        };
        match current.kind {
            Kind::Box => Some(if lift { Cue::LiftBox } else { Cue::PlaceBox }),
            Kind::Bag => Some(Cue::Bag),
            Kind::Can => Some(Cue::Can),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Objects {
    known: BTreeMap<u32, State>,
    tick: Option<u64>,
}

impl Objects {
    fn observe(&mut self, tick: u64, items: &[Object], mut emit: impl FnMut(Cue, [f32; 3], f32)) {
        if self.tick == Some(tick) {
            return;
        }
        if self.tick.is_some_and(|last| tick < last) {
            self.known.clear();
        }
        self.tick = Some(tick);
        self.known.retain(|id, _| items.iter().any(|o| o.id == *id));
        for &object in items {
            let state = self
                .known
                .entry(object.id)
                .or_insert_with(|| State::new(object));
            if let Some(cue) = state.transition(object) {
                let intensity = (0.50 + object.mass.sqrt() * 0.10).min(1.);
                emit(cue, object.position, intensity);
            }
        }
    }
}

fn jump(last: &mut u64, event: MotionTransition, tick: u64) -> bool {
    if event.serial <= *last || event.tick > tick {
        return false;
    }
    *last = event.serial;
    tick - event.tick <= 12
        && matches!(
            event.change,
            MotionChange::Takeoff {
                cause: TakeoffCause::Jump
            }
        )
}

#[derive(Default)]
struct UiHistory {
    menu: Option<u8>,
    newest: Option<Instant>,
    chat_at: Option<Instant>,
    click_at: Option<Instant>,
}

fn due(last: &mut Option<Instant>, now: Instant, gap: u64) -> bool {
    if last
        .is_some_and(|earlier| now.saturating_duration_since(earlier) < Duration::from_millis(gap))
    {
        return false;
    }
    *last = Some(now);
    true
}

impl UiHistory {
    fn update(
        &mut self,
        menu: u8,
        clicked: bool,
        newest: Option<Instant>,
        now: Instant,
    ) -> [bool; 2] {
        let before = self.menu.replace(menu);
        let fresh = newest.is_some() && self.newest != newest;
        self.newest = newest;
        let Some(old) = before else { return [false; 2] };
        [
            (old != menu || clicked) && due(&mut self.click_at, now, 65),
            fresh && due(&mut self.chat_at, now, 180),
        ]
    }
}

#[derive(Default)]
pub(super) struct History {
    objects: Objects,
    ui: UiHistory,
    serials: BTreeMap<NetId, u64>,
}

pub(super) fn publish(
    audio: Option<Res<GameAudio>>,
    world: Res<ClientWorld>,
    actors: Res<CharacterViewFrame>,
    motions: Res<CharacterMotionEvents>,
    input: Option<Res<InputRuntime>>,
    (mouse, capture): (
        Res<ButtonInput<MouseButton>>,
        Option<Res<ImguiInputCapture>>,
    ),
    mut history: Local<History>,
) {
    let Some(audio) = audio else { return };
    if world.disconnected.is_some() {
        *history = History::default();
        return;
    }
    history.objects.observe(
        world.objects_tick,
        &world.objects,
        |cue, position, intensity| {
            audio.pipe.feedback(cue, position, intensity);
        },
    );
    let screen = input.as_ref().map_or(0, |i| {
        u8::from(i.menu_open)
            | u8::from(i.settings_open) << 1
            | u8::from(i.map_open) << 2
            | u8::from(i.screenshot_open) << 3
            | u8::from(i.gallery_open) << 4
            | u8::from(i.modal() && !i.chat_open) << 5
    });
    let clicked = screen != 0
        && mouse.just_released(MouseButton::Left)
        && capture
            .as_deref()
            .is_some_and(ImguiInputCapture::wants_pointer_input);
    let newest = world
        .chat
        .entries()
        .next_back()
        .map(|message| message.received);
    let [menu, chat] = history.ui.update(screen, clicked, newest, Instant::now());
    if menu {
        audio.pipe.feedback(Cue::Menu, [0.; 3], 0.65);
    }
    if chat {
        audio.pipe.feedback(Cue::Chat, [0.; 3], 0.55);
    }
    history
        .serials
        .retain(|id, _| actors.0.iter().any(|a| a.identity.entity == *id));
    for actor in &actors.0 {
        let id = actor.identity.entity;
        let transition = actor
            .motion
            .into_iter()
            .chain(
                motions
                    .events
                    .iter()
                    .filter(|(who, _)| *who == id)
                    .map(|(_, change)| *change),
            )
            .max_by_key(|event| event.serial);
        let last = history
            .serials
            .entry(id)
            .or_insert_with(|| transition.map_or(0, |t| t.serial));
        if let Some(event) = transition
            && jump(last, event, motions.tick)
            && actor.health > 0.
            && actor.water.is_none()
        {
            audio.pipe.feedback(Cue::Jump, actor.position, 0.82);
        }
    }
}
