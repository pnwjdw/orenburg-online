//! Combine the motor's support with streamed city geometry and native shoe skinning.
use super::{Ground, Hit, Layer, MAX_SOURCES, shoes::Shoes, tangent};
use crate::{arena_view::FollowCamera, replication::ClientWorld};
use bevy::prelude::*;
use oren_audio::Surface;
use oren_characters::view::{CharacterSeatFrame, CharacterViewFrame, CharacterVisual, FootPlant};
use oren_shared::NetId;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(crate) struct Reading {
    pub anchor: [f32; 3],
    pub floor: Option<Surface>,
    pub weights: [Option<f32>; 2],
    pub positions: [[f32; 3]; 2],
    pub surfaces: [Option<Surface>; 2],
}

#[derive(Resource, Default)]
pub(crate) struct Footsteps {
    ground: Ground,
    shoes: BTreeMap<NetId, Shoes>,
    readings: Vec<(NetId, Reading)>,
    pub(crate) diagnostics: Diagnostics,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct Diagnostics {
    moving: u64,
    resolved: u64,
    soles: [u64; 2],
    planted: [u64; 2],
    lowest_mm: [Option<i32>; 2],
    highest_mm: [Option<i32>; 2],
}

impl Diagnostics {
    fn record(&mut self, side: usize, gap: f32, weight: Option<f32>) {
        if gap.is_finite() {
            let mm = (gap * 1000.).round() as i32;
            self.soles[side] += 1;
            self.planted[side] += u64::from(weight.is_some_and(|w| w >= 0.6));
            self.lowest_mm[side] = Some(self.lowest_mm[side].map_or(mm, |v| v.min(mm)));
            self.highest_mm[side] = Some(self.highest_mm[side].map_or(mm, |v| v.max(mm)));
        }
    }
}

impl Footsteps {
    pub(crate) fn reading(&self, id: NetId) -> Option<&Reading> {
        self.readings
            .iter()
            .find_map(|(actor, value)| (*actor == id).then_some(value))
    }
}

fn base_surface(hit: Hit, point: Vec3, up: Vec3) -> Option<Surface> {
    if hit.normal.dot(up) < 0.92 || (point - hit.point).dot(hit.normal).abs() > 0.085 {
        return None;
    }
    match hit.layer {
        Layer::Road => Some(Surface::Asphalt),
        Layer::Ground => Some(Surface::Dirt),
        Layer::Paving => Some(Surface::Tile),
        Layer::Rail => Some(Surface::Metal),
        Layer::Water => None,
    }
}

fn sole_weight(point: Vec3, plane: Vec3, up: Vec3) -> Option<f32> {
    let displacement = point - plane;
    let gap = displacement.dot(up);
    (displacement.length_squared() < 1.5 && gap >= -0.085)
        .then(|| (1. - gap.abs() / 0.085).clamp(0., 1.))
}

pub(crate) fn sample(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    let camera = world
        .query_filtered::<&GlobalTransform, With<FollowCamera>>()
        .single(world)
        .map(GlobalTransform::translation)
        .ok();
    let mut visuals = world.query::<(&CharacterVisual, Option<&FootPlant>)>();
    world.resource_scope(|world, mut state: Mut<Footsteps>| {
        let state = &mut *state;
        state.readings.clear();
        let client = world.resource::<ClientWorld>();
        let actors = world.resource::<CharacterViewFrame>();
        let seats = world.resource::<CharacterSeatFrame>();
        if client.disconnected.is_some() {
            state.shoes.clear();
            state.ground = Ground::default();
            return;
        }
        for (visual, plant) in visuals.iter(world) {
            let id = visual.id();
            let Some(actor) = actors.0.iter().find(|p| p.identity.entity == id) else {
                continue;
            };
            let Some(model) = visual.active_model() else {
                continue;
            };
            let city = actor.ground_support.is_none_or(|s| s.surface.is_none());
            let centre = Vec3::from_array(actor.position);
            if !actor.grounded
                || actor.water.is_some()
                || actor.health <= 0.
                || seats.0.contains_key(&id)
                || client.objects.iter().any(|o| o.occupied_by(id.get()))
                || (!city && plant.is_some())
                || camera.is_none_or(|eye| eye.distance_squared(centre) > 20. * 20.)
            {
                continue;
            }
            let moving = city && Vec3::from_array(actor.velocity).xz().length_squared() >= 0.25;
            state.diagnostics.moving += u64::from(moving);
            let (anchor, up) = if let Some(support) = actor.ground_support {
                (
                    Vec3::from_array(support.point),
                    Vec3::from_array(support.normal).normalize_or_zero(),
                )
            } else if let Some(hit) =
                state
                    .ground
                    .under_capsule(world, centre, actor.capsule_height)
            {
                (hit.point, hit.normal)
            } else {
                continue;
            };
            let Some(axis) = tangent(Quat::from_rotation_y(actor.body_yaw) * Vec3::NEG_Z, up)
            else {
                continue;
            };
            let mut reading = Reading {
                anchor: anchor.to_array(),
                floor: None,
                weights: [None; 2],
                positions: [anchor.to_array(); 2],
                surfaces: [None; 2],
            };
            if city {
                reading.floor = state
                    .ground
                    .at(world, anchor)
                    .and_then(|h| base_surface(h, anchor, up));
                if reading.floor.is_none() {
                    continue;
                }
                state.diagnostics.resolved += u64::from(moving);
            }
            let points = if let Some(plant) = plant {
                let contacts = plant.contacts();
                reading.weights =
                    contacts.map(|foot| (!foot.reach_limited).then_some(foot.source_weight));
                contacts.map(|foot| Some(Vec3::from_array(foot.corrected_ball_world)))
            } else {
                if state
                    .shoes
                    .get(&id)
                    .is_none_or(|s| !s.current(world, model, now))
                {
                    state.shoes.insert(id, Shoes::load(world, model, now));
                }
                let Some(shoes) = state.shoes.get(&id) else {
                    continue;
                };
                shoes.measure(world, axis, up)
            };
            for (side, point) in points.into_iter().enumerate() {
                let Some(point) = point else { continue };
                reading.positions[side] = point.to_array();
                if plant.is_none() {
                    reading.weights[side] = sole_weight(point, anchor, up);
                }
                if city && reading.weights[side].is_some_and(|weight| weight > 0.) {
                    let hit = state.ground.at(world, point);
                    reading.surfaces[side] = hit.and_then(|h| base_surface(h, point, up));
                    if reading.surfaces[side].is_none() {
                        reading.weights[side] = None;
                    }
                }
                if moving {
                    state
                        .diagnostics
                        .record(side, (point - anchor).dot(up), reading.weights[side]);
                }
            }
            state.readings.push((id, reading));
            if state.readings.len() >= MAX_SOURCES {
                break;
            }
        }
        state
            .shoes
            .retain(|id, _| state.readings.iter().any(|(actor, _)| actor == id));
    });
}
