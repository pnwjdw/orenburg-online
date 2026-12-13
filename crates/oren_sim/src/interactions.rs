//! Authoritative street objects. Only the server chooses a target and checks a path.
//! The actor and bed IDs in a support always refer to live replicated entities.

mod cargo;
mod handling;
mod space;

use crate::{AuthoritativePlayer, Session, SimError};
use avian3d::prelude::{Collider, Position, RigidBody, Rotation};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use oren_characters::sim::{CharacterDefinition, MotorInput, TraversalBarrier};
use oren_interact::{Kind, Object, Support};
use oren_shared::{NetId, PlayerInput, PlayerSnapshot, ServerMessage, VehicleAction};
use std::collections::BTreeMap;

pub(crate) use cargo::{cargo_clear, valid_load_bed};
pub(crate) use handling::{action, release};

#[derive(Default, Resource)]
pub(crate) struct Objects {
    items: Vec<Object>,
    bodies: BTreeMap<u32, Entity>,
    // Entries waiting for verified near-map triangles do not have physical or visible duplicates.
    awaiting: Option<Vec<Object>>,
    revision: u64,
    slide: BTreeMap<u32, cargo::Slide>,
    cars: Vec<cargo::Car>,
    previous: BTreeMap<u64, Vec3>,
    fallback: Option<Object>,
}

#[derive(Component)]
pub(crate) struct ObjectBody;

impl Objects {
    fn owned(&self, player: u64) -> Option<usize> {
        self.items
            .iter()
            .position(|o| o.held_by(player) || o.occupied_by(player))
    }

    fn remove_body(&mut self, world: &mut World, id: u32) {
        if let Some(entity) = self.bodies.remove(&id) {
            world.despawn(entity);
        }
    }

    fn set(&mut self, world: &mut World, index: usize, item: Object) {
        self.items[index] = item;
        if item.broken || !matches!(item.support, Support::Ground | Support::Seated { .. }) {
            self.remove_body(world, item.id);
            return;
        }
        let (position, yaw) = item.pose();
        let pose = (
            Position(Vec3::from_array(position)),
            Rotation(Quat::from_rotation_y(yaw)),
        );
        if let Some(&entity) = self.bodies.get(&item.id) {
            world.entity_mut(entity).insert(pose);
        } else {
            let [x, y, z] = item.size;
            let entity = world
                .spawn((
                    ObjectBody,
                    TraversalBarrier,
                    RigidBody::Static,
                    pose,
                    Collider::cuboid(x, y, z),
                ))
                .id();
            self.bodies.insert(item.id, entity);
        }
    }

    fn insert(&mut self, world: &mut World, item: Object) {
        let index = self.items.len();
        self.items.push(item);
        self.set(world, index, item);
    }

    fn initialize(&mut self, world: &mut World, near: Vec3) -> Result<(), SimError> {
        if self.awaiting.is_none() {
            let city = !world.contains_resource::<crate::arena::InstalledArena>();
            self.awaiting = Some(crate::object_catalog::initial(world, city)?);
        }
        let pending = self
            .awaiting
            .as_mut()
            .ok_or(SimError::Invariant("street catalog"))?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut i = 0;
        while i < pending.len() {
            let item = pending[i];
            if (near - Vec3::from_array(item.position))
                .with_y(0.)
                .length_squared()
                > 60. * 60.
            {
                i += 1;
                continue;
            }
            if let Some(ground) = space::ground(world, item, None)? {
                pending.remove(i);
                let mut placed = item;
                placed.position[1] = ground + placed.size[1] * 0.5;
                self.items.push(placed);
            } else {
                i += 1;
            }
        }
        for i in 0..self.items.len() {
            let item = self.items[i];
            if !self.bodies.contains_key(&item.id)
                && !item.broken
                && item.support == Support::Ground
            {
                self.set(world, i, item);
            }
        }
        self.items.sort_by_key(|item| item.id);
        Ok(())
    }
}

pub(crate) fn snapshot(world: &World) -> Vec<Object> {
    world
        .get_resource::<Objects>()
        .map(|o| o.items.clone())
        .unwrap_or_default()
}

pub(crate) fn reset(world: &mut World) {
    let previous = world.remove_resource::<Objects>().unwrap_or_default();
    for (_, entity) in previous.bodies {
        world.despawn(entity);
    }
    cargo::restore_mass(world);
    world.insert_resource(Objects {
        revision: previous.revision.wrapping_add(1),
        ..Default::default()
    });
}

pub(crate) fn replace(world: &mut World, items: Vec<Object>) -> Result<(), SimError> {
    if !oren_interact::validate(&items) || !cargo_clear(&items) {
        return Err(SimError::Definition("Повреждены данные предметов".into()));
    }
    let cars = cargo::vehicles(world);
    let player = world
        .resource::<Session>()
        .player
        .and_then(|id| world.get::<AuthoritativePlayer>(id))
        .map(|p| p.snapshot.identity.entity.get());
    for item in &items {
        match item.support {
            Support::Bed { vehicle, .. }
                if !cars.iter().any(|car| {
                    car.id == vehicle && valid_load_bed(item, car.shape, car.centre.to_array())
                }) =>
            {
                return Err(SimError::Definition("Груз за пределами кузова".into()));
            }
            Support::Held { player: p } | Support::Seated { player: p } if Some(p) != player => {
                return Err(SimError::Definition("Неизвестный владелец предмета".into()));
            }
            _ => {}
        }
    }
    reset(world);
    if items.is_empty() {
        return Ok(());
    }
    let city = !world.contains_resource::<crate::arena::InstalledArena>();
    let pending = crate::object_catalog::initial(world, city)?
        .into_iter()
        .filter(|item| !items.iter().any(|o| o.id == item.id))
        .collect();
    world.resource_scope(|world, mut objects: Mut<Objects>| {
        objects.awaiting = Some(pending);
        for item in items {
            objects.insert(world, item);
        }
        cargo::update_mass(world, &objects.items, &cars);
    });
    Ok(())
}

pub(crate) fn step(world: &mut World) -> Result<(), SimError> {
    let Some(actor) = world.resource::<Session>().player else {
        return Ok(());
    };
    let Some(owner) = world.get::<AuthoritativePlayer>(actor) else {
        return Ok(());
    };
    let near = Vec3::from_array(owner.snapshot.position);
    let tick = world.resource::<oren_env::Environment>().tick();
    world.resource_scope(|world, mut objects: Mut<Objects>| {
        if objects.awaiting.is_none() || tick.is_multiple_of(30) {
            objects.initialize(world, near)?;
        }
        if objects.items.is_empty() {
            return Ok(());
        }
        let mut cars = std::mem::take(&mut objects.cars);
        cargo::sample(world, &mut cars);
        if !cars.is_empty() {
            cargo::step(world, &mut objects, &cars);
        }
        objects.cars = cars;
        Ok(())
    })
}

pub(crate) fn follow(
    players: Query<(Entity, &AuthoritativePlayer)>,
    spatial: avian3d::prelude::SpatialQuery,
    mut objects: ResMut<Objects>,
) {
    for (actor, owner) in &players {
        let p = &owner.snapshot;
        if let Some(i) = objects.owned(p.identity.entity.get()) {
            let item = objects.items[i];
            if item.kind.portable() {
                let carried = handling::carried(item, p);
                if space::follows(&spatial, actor, item, carried) {
                    objects.items[i] = carried;
                }
            }
        }
    }
}

pub(crate) fn busy(world: &World) -> bool {
    world.get_resource::<Objects>().is_some_and(|objs| {
        objs.items
            .iter()
            .any(|item| matches!(item.support, Support::Held { .. } | Support::Seated { .. }))
    })
}

pub(crate) fn has_cargo(world: &World, id: NetId) -> bool {
    world.get_resource::<Objects>().is_some_and(|objs| {
        objs.items
            .iter()
            .any(|item| matches!(item.support,Support::Bed{vehicle,..} if vehicle==id.get()))
    })
}

// The stationary capsule reserves the checked standing place in front of the bench.
// The network pose is the seat contact, just as a rider is represented at a seat.
pub(crate) fn pose(world: &World, player: &mut PlayerSnapshot) {
    if let Some(bench) = world
        .resource::<Objects>()
        .items
        .iter()
        .find(|o| o.occupied_by(player.identity.entity.get()))
    {
        player.position = bench.seat();
        player.body_yaw = bench.yaw;
        player.velocity = [0.; 3];
        player.grounded = false;
        player.ground_support = None;
        player.motion = None;
        player.low_ledge = None;
        player.crouched = false;
    }
}

fn restricted(input: PlayerInput, carrying: bool) -> PlayerInput {
    PlayerInput {
        view_yaw: input.view_yaw,
        view_pitch: input.view_pitch,
        walk: carrying && input.walk,
        movement: if carrying { input.movement } else { [0.; 2] },
        ..Default::default()
    }
}

pub(crate) fn input(world: &World, entity: Entity, input: PlayerInput) -> PlayerInput {
    if let Some(actor) = world.get::<AuthoritativePlayer>(entity) {
        let objs = world.resource::<Objects>();
        if let Some(i) = objs.owned(actor.snapshot.identity.entity.get()) {
            return restricted(input, objs.items[i].kind.portable());
        }
    }
    input
}

fn load_factor(def: &CharacterDefinition, kg: f32, speed: f32, walk: bool) -> f32 {
    let base = if walk { def.walk_speed } else { def.run_speed };
    let dt = 1. / oren_shared::SIMULATION_HZ as f32;
    let accel = def.run_speed / def.acceleration_seconds * def.mass / (def.mass + kg);
    let max_speed = base * def.mass / (def.mass + 2. * kg);
    (max_speed.min(speed + accel * dt) / base).clamp(0., 1.)
}

pub(crate) fn adjust_motor(
    objects: &Objects,
    player: &AuthoritativePlayer,
    def: &CharacterDefinition,
    motor: &mut MotorInput,
    entity: Entity,
    spatial: &avian3d::prelude::SpatialQuery,
) {
    let p = &player.snapshot;
    let Some(i) = objects.owned(p.identity.entity.get()) else {
        return;
    };
    let item = objects.items[i];
    let input = &mut motor.intent;
    *input = restricted(*input, item.kind.portable());
    motor.jump_pressed = false;
    if item.kind.portable() {
        if !space::walking_clear(spatial, entity, p, item, *input, def) {
            input.movement = [0.; 2];
            return;
        }
        let scale = load_factor(
            def,
            item.mass,
            p.velocity[0].hypot(p.velocity[2]),
            input.walk,
        );
        input.movement = input.movement.map(|n| n * scale);
    }
}

/// A full changing set coalesces under back pressure. Do not send arena empties
/// until a real set has been observed. A load invalidates even an identical set.
#[derive(Default)]
pub(crate) struct Outbox {
    sent: Option<(u64, u64, Vec<Object>)>,
    queued: Option<(u64, ServerMessage)>,
}

impl Outbox {
    pub(crate) fn sample(&mut self, tick: u64, state: &Objects) {
        if self
            .sent
            .as_ref()
            .is_some_and(|(previous, _, _)| tick >= *previous && tick - previous < 3)
        {
            return;
        }
        if self
            .sent
            .as_ref()
            .map_or(state.items.is_empty(), |(_, revision, items)| {
                *revision == state.revision && items == &state.items
            })
        {
            self.queued = None;
            return;
        }
        self.queued = Some((
            state.revision,
            ServerMessage::Objects {
                tick,
                objects: state.items.clone(),
            },
        ));
    }
    pub(crate) fn pending(&self) -> Option<&ServerMessage> {
        self.queued.as_ref().map(|(_, m)| m)
    }
    pub(crate) fn sent(&mut self) {
        if let Some((revision, ServerMessage::Objects { tick, objects })) = self.queued.take() {
            self.sent = Some((tick, revision, objects));
        }
    }
}
