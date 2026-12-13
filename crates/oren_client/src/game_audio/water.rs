//! Spatial water contacts follow presented movement, never key presses.
mod spray;

use super::{FollowCamera, GameAudio};
use crate::replication::ClientWorld;
use bevy::prelude::*;
use oren_audio::WaterCue;
use oren_characters::view::{CharacterSeatFrame, CharacterSurfaceFrame, CharacterViewFrame};
use oren_shared::{NetId, SIMULATION_HZ, WaterMode, WaterState};
use std::collections::BTreeMap;

const RANGE: f32 = 22.;
const MAX_SOURCES: usize = 24;

pub(super) fn install(app: &mut App) {
    app.init_resource::<Water>().add_systems(
        PostUpdate,
        (publish.after(super::produce), spray::draw).chain(),
    );
}

#[derive(Resource, Default)]
struct Water {
    immersion: f32,
    actors: BTreeMap<NetId, Motion>,
    effects: spray::Spray,
}

#[derive(Clone, Copy)]
struct Sample {
    time: f64,
    position: Vec3,
    water: Option<WaterState>,
    velocity: Vec3,
    yaw: f32,
}

#[derive(Clone, Copy)]
struct Contact {
    cue: WaterCue,
    position: Vec3,
    surface: f32,
    force: f32,
}

#[derive(Default)]
struct Motion {
    last: Option<Sample>,
    distance: f32,
    bubble: f64,
    left: bool,
}

impl Motion {
    fn advance(&mut self, current: Sample) -> Option<Contact> {
        if self.last.is_some_and(|old| old.time == current.time) {
            return None;
        }
        let old = self.last.replace(current)?;
        let dt = current.time - old.time;
        let delta = current.position - old.position;
        if !(0.0..=0.5).contains(&dt) || delta.length_squared() > 4. {
            self.distance = 0.;
            self.bubble = 0.;
            return None;
        }
        let previous = old.water.map(|w| w.mode);
        let mode = current.water.map(|w| w.mode);
        let mut at = current.position;
        let surface = match (current.water, old.water) {
            (Some(w), _) => w.surface_y,
            (None, Some(w)) => {
                at = old.position;
                w.surface_y
            }
            _ => return None,
        };
        let speed = current.velocity.xz().length();
        let movement = (speed / 3.).clamp(0., 1.);
        let transition = if previous != mode {
            self.distance = 0.;
            self.bubble = 0.;
            match (previous, mode) {
                (_, None) => Some(WaterCue::Exit),
                (_, Some(WaterMode::Diving)) => Some(WaterCue::Dive),
                (Some(WaterMode::Diving), _) => Some(WaterCue::Surface),
                (None, _) => Some(WaterCue::Enter),
                _ => None,
            }
        } else {
            None
        };
        let (cue, force) = if let Some(cue) = transition {
            let impact = (-old.velocity.y * 0.08).clamp(0., 0.43);
            (cue, (0.53 + 0.29 * movement + impact).min(1.))
        } else {
            let water = current.water?;
            let (step, cue, side) = match water.mode {
                WaterMode::Wading => (0.62, WaterCue::Wade, 0.12),
                WaterMode::Swimming => (0.91, WaterCue::Stroke, 0.38),
                WaterMode::Diving => (1.07, WaterCue::Pull, 0.31),
            };
            self.distance += delta.xz().length();
            if water.mode == WaterMode::Diving {
                self.bubble += dt;
            }
            if self.distance >= step {
                self.distance %= step;
                self.left = !self.left;
                let right = Quat::from_rotation_y(current.yaw) * Vec3::X;
                at += right * if self.left { -side } else { side };
                (cue, 0.32 + 0.62 * movement)
            } else if water.mode == WaterMode::Diving
                && self.bubble >= 0.76 + 0.70 * f64::from(water.oxygen)
            {
                self.bubble = 0.;
                at.y = (at.y + 0.32).min(surface - 0.04);
                (WaterCue::Bubbles, 0.38 + 0.32 * (1. - water.oxygen))
            } else {
                return None;
            }
        };
        if !matches!(cue, WaterCue::Bubbles | WaterCue::Pull) {
            at.y = surface;
        }
        Some(Contact {
            cue,
            force,
            surface,
            position: at,
        })
    }
}

fn publish(
    world: Res<ClientWorld>,
    actors: Res<CharacterViewFrame>,
    seats: Res<CharacterSeatFrame>,
    surfaces: Res<CharacterSurfaceFrame>,
    camera: Query<&GlobalTransform, With<FollowCamera>>,
    audio: Option<Res<GameAudio>>,
    mut state: ResMut<Water>,
) {
    let view = camera.single().ok().map(GlobalTransform::translation);
    let id = world.identity.as_ref().map(|actor| actor.entity);
    let active =
        world.disconnected.is_none() && id.is_some() && view.is_some() && surfaces.stamp.is_some();
    let immersion = if active && !world.free_camera {
        actors
            .0
            .iter()
            .find(|p| Some(p.identity.entity) == id)
            .zip(view)
            .map_or(0., |(p, eye)| {
                crate::arena_view::water::submersion(p, eye.y)
            })
    } else {
        0.
    };
    if state.immersion != immersion
        && let Some(audio) = &audio
        && audio.pipe.submersion(immersion)
    {
        state.immersion = immersion;
    }
    let Some((eye, stamp)) = view.zip(surfaces.stamp).filter(|_| active) else {
        state.actors.clear();
        state.effects.clear();
        return;
    };
    let time = (stamp.older_tick as f64
        + stamp.newer_tick.saturating_sub(stamp.older_tick) as f64 * stamp.alpha)
        / f64::from(SIMULATION_HZ);
    state.effects.advance(time);
    state.actors.retain(|key, _| {
        actors.0.iter().any(|a| {
            a.identity.entity == *key
                && a.health > 0.
                && !seats.0.contains_key(key)
                && Vec3::from_array(a.position).distance_squared(eye) <= RANGE * RANGE
        })
    });
    for actor in &actors.0 {
        let entity = actor.identity.entity;
        let position = Vec3::from_array(actor.position);
        if actor.health <= 0.
            || seats.0.contains_key(&entity)
            || position.distance_squared(eye) > RANGE * RANGE
            || (state.actors.len() >= MAX_SOURCES && !state.actors.contains_key(&entity))
        {
            continue;
        }
        let event = state.actors.entry(entity).or_default().advance(Sample {
            time,
            position,
            water: actor.water,
            velocity: Vec3::from_array(actor.velocity),
            yaw: actor.body_yaw,
        });
        if let Some(contact) = event {
            if let Some(audio) = &audio {
                audio
                    .pipe
                    .water(contact.cue, contact.position.to_array(), contact.force);
            }
            state.effects.emit(contact);
        }
    }
}
