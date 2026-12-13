//! Keep a grounded pedestrian on real support while a known neighbor loads.

use super::{CollisionStream, Target};
use crate::{Session, map_collision::MapTerrain, vehicle_world::riding};
use avian3d::prelude::Position;
use bevy_ecs::prelude::{Entity, Resource, World};
use bevy_math::{Quat, Vec2, Vec3};
use bevy_time::{Fixed, Time};
use oren_characters::sim::{CharacterDefinition, CharacterMotor, MotorInput};
use oren_mapgen::chunks::ChunkId;

const NEIGHBORS: [[i32; 2]; 8] = [
    [-1, -1],
    [0, -1],
    [1, -1],
    [-1, 0],
    [1, 0],
    [-1, 1],
    [0, 1],
    [1, 1],
];

#[derive(Clone, Copy)]
struct Unready {
    actor: Entity,
    neighbors: [Option<ChunkId>; NEIGHBORS.len()],
}

#[derive(Default, Resource)]
pub(crate) struct WalkGuard {
    next_step: Option<Unready>,
    held: Option<Entity>,
}

pub(super) fn refresh(world: &mut World, stream: &CollisionStream, ordinary: bool) {
    let next_step = if ordinary {
        (|| {
            let actor = world.get_resource::<Session>()?.player?;
            let position = world.get::<Position>(actor)?.0;
            let current = Target::new([position.x, position.z]).ok()?.tile;
            let neighbors = NEIGHBORS.map(|[dx, dz]| {
                let id = ChunkId {
                    x: current.x + dx,
                    z: current.z + dz,
                };
                (stream.catalogues(id) && !stream.physics_loaded_at(world, id)).then_some(id)
            });
            neighbors
                .iter()
                .any(Option::is_some)
                .then_some(Unready { actor, neighbors })
        })()
    } else {
        None
    };
    if let Some(mut guard) = world.get_resource_mut::<WalkGuard>() {
        guard.next_step = next_step;
    }
}

/// Evaluate accepted input after the seat system has handled actor ownership.
pub(crate) fn hold(world: &mut World) {
    let Some(Unready { actor, neighbors }) = world.resource::<WalkGuard>().next_step else {
        return;
    };
    if world.resource::<Session>().player != Some(actor)
        || riding::approaching_or_seated(world, actor)
    {
        return;
    }
    let (Some(motor), Some(position), Some(input)) = (
        world.get::<CharacterMotor>(actor),
        world.get::<Position>(actor),
        world.get::<MotorInput>(actor),
    ) else {
        return;
    };
    let state = motor.state();
    if motor.water_state().is_none()
        && (!state.grounded
            || !state
                .ground_support_entity
                .is_some_and(|id| world.get::<MapTerrain>(id).is_some()))
    {
        return;
    }
    let definition = world.resource::<CharacterDefinition>();
    let time = world.resource::<Time<Fixed>>().timestep().as_secs_f32();
    let current = Vec2::new(state.velocity.x, state.velocity.z);
    let max_speed = definition
        .sprint_speed
        .max(definition.run_speed)
        .max(current.length());
    let distance = definition.radius + definition.skin_width * 2.0 + max_speed * time;
    let intent = Quat::from_rotation_y(input.intent.view_yaw)
        * Vec3::new(input.intent.movement[0], 0.0, -input.intent.movement[1]);
    let origin = Vec2::new(position.0.x, position.0.z);
    let directions = [current, Vec2::new(intent.x, intent.z)];
    let blocked = directions
        .into_iter()
        .filter(|direction| direction.length_squared() > 1e-8)
        .any(|direction| {
            let endpoint = origin + direction.normalize_or_zero() * distance;
            neighbors
                .into_iter()
                .flatten()
                .any(|tile| enters(origin, endpoint, tile))
        });
    if blocked && let Some(mut motor) = world.get_mut::<CharacterMotor>(actor) {
        motor.hold_for_map(true);
        world.resource_mut::<WalkGuard>().held = Some(actor);
    }
}

/// End only this guard's single fixed-step hold, before any next-step seat action.
pub(crate) fn release(world: &mut World) {
    let actor = world.resource_mut::<WalkGuard>().held.take();
    if let Some(actor) = actor
        && let Some(mut motor) = world.get_mut::<CharacterMotor>(actor)
    {
        motor.hold_for_map(false);
    }
}

fn enters(origin: Vec2, endpoint: Vec2, tile: ChunkId) -> bool {
    let [min_x, min_z] = tile.origin_mm();
    let [max_x, max_z] = ChunkId {
        x: tile.x + 1,
        z: tile.z + 1,
    }
    .origin_mm();
    let mut start = 0.0_f64;
    let mut end = 1.0_f64;
    for (axis, lo, hi) in [(0, min_x, max_x), (1, min_z, max_z)] {
        let position = f64::from(origin[axis]) * 1000.0;
        let delta = f64::from(endpoint[axis] - origin[axis]) * 1000.0;
        let (lo, hi) = (lo as f64, hi as f64);
        if delta == 0.0 {
            if position < lo || position >= hi {
                return false;
            }
        } else {
            let (a, b) = ((lo - position) / delta, (hi - position) / delta);
            start = start.max(a.min(b));
            end = end.min(a.max(b));
        }
    }
    // A single corner touch is not travel into the unavailable area.
    end > start
}
