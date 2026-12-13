//! Bounded collision geometry with atomic identity allocation and reload plans.

use avian3d::prelude::{Collider, Position, RigidBody, Rotation};
use bevy_ecs::prelude::*;
use bevy_math::{EulerRot, Quat, Vec3};
use oren_characters::sim::TraversalBarrier;
use oren_shared::{
    IdAllocator, SurfaceKey, SurfacePose, SurfaceShape, SurfaceSnapshot, Validate,
    arena::{ArenaBox, ArenaDefinition},
};
use std::collections::{BTreeMap, BTreeSet};

use crate::{AuthoritativePlayer, Session, SimError};

#[derive(Resource)]
pub(crate) struct InstalledArena {
    pub definition: ArenaDefinition,
    bodies: BTreeMap<String, InstalledBody>,
}

#[derive(Clone, Copy)]
struct InstalledBody {
    entity: Entity,
    key: SurfaceKey,
}

/// Name of the installed training-ground body behind a collider.
pub(crate) fn body_name(world: &World, entity: Entity) -> Option<&str> {
    world
        .get_resource::<InstalledArena>()?
        .bodies
        .iter()
        .find(|(_, body)| body.entity == entity)
        .map(|(name, _)| name.as_str())
}

#[derive(Component)]
pub(crate) struct ArenaBody {
    pub key: SurfaceKey,
}

/// Entirely prepared before mutating the world or the shared ID allocator.
#[derive(Clone)]
pub(crate) struct PreparedArena {
    definition: ArenaDefinition,
    bodies: Vec<PreparedBody>,
    removed: Vec<Entity>,
    pub ids: IdAllocator,
}

impl PreparedArena {
    /// Read-only planned identities, before any spawn/despawn or resource commit.
    pub(crate) fn surface_keys(&self) -> impl Iterator<Item = (&str, SurfaceKey)> {
        self.bodies
            .iter()
            .map(|body| (body.definition.name.as_str(), body.key))
    }
}

#[derive(Clone)]
struct PreparedBody {
    definition: ArenaBox,
    key: SurfaceKey,
    retained: Option<Entity>,
}

pub(crate) fn prepare_initial(definition: ArenaDefinition) -> Result<PreparedArena, SimError> {
    prepare(definition, None, IdAllocator::default())
}

pub(crate) fn prepare_reload(
    world: &World,
    definition: ArenaDefinition,
) -> Result<PreparedArena, SimError> {
    checked_reload_surfaces(world)?;
    prepare(
        definition,
        Some(world.resource::<InstalledArena>()),
        world.resource::<Session>().ids.clone(),
    )
}

/// Read each retained collider before accepting a geometry or material reload.
pub(crate) fn checked_reload_surfaces(world: &World) -> Result<Vec<SurfaceSnapshot>, SimError> {
    // Missing entities/components cannot be silently retained by a successful reload.
    let actual = snapshots(world)?;
    let previous = world.resource::<InstalledArena>();
    if actual.len() != previous.definition.boxes.len()
        || previous.definition.boxes.iter().any(|body| {
            !actual.iter().any(|surface| {
                surface.data_name == body.name
                    && surface.shape == SurfaceShape::Cuboid { size: body.size }
            })
        })
    {
        return Err(SimError::Invariant("installed surface geometry mismatch"));
    }
    Ok(actual)
}

fn prepare(
    definition: ArenaDefinition,
    previous: Option<&InstalledArena>,
    mut ids: IdAllocator,
) -> Result<PreparedArena, SimError> {
    definition.validate()?;
    let mut bodies = Vec::with_capacity(definition.boxes.len());
    let mut retained_entities = BTreeSet::new();
    for body in &definition.boxes {
        let previous_body = previous.and_then(|arena| arena.bodies.get(&body.name));
        let old_definition = previous.and_then(|arena| {
            arena
                .definition
                .boxes
                .iter()
                .find(|old| old.name == body.name)
        });
        let unchanged = old_definition.is_some_and(|old| {
            old.size == body.size
                && old.position == body.position
                && old.rotation_degrees == body.rotation_degrees
        });
        let key = match previous_body {
            Some(old) => SurfaceKey {
                id: old.key.id,
                revision: if unchanged {
                    old.key.revision
                } else {
                    old.key
                        .revision
                        .checked_add(1)
                        .ok_or(SimError::Invariant("surface revision exhausted"))?
                },
            },
            None => SurfaceKey {
                id: ids.allocate()?,
                revision: 1,
            },
        };
        key.validate()?;
        let retained = previous_body.filter(|_| unchanged).map(|old| old.entity);
        if let Some(entity) = retained {
            retained_entities.insert(entity);
        }
        bodies.push(PreparedBody {
            definition: body.clone(),
            key,
            retained,
        });
    }
    let removed = previous
        .into_iter()
        .flat_map(|arena| arena.bodies.values())
        .filter(|body| !retained_entities.contains(&body.entity))
        .map(|body| body.entity)
        .collect();
    Ok(PreparedArena {
        definition,
        bodies,
        removed,
        ids,
    })
}

/// Infallible application of a fully checked plan at the same exclusive step boundary.
pub(crate) fn install(world: &mut World, prepared: PreparedArena) {
    for entity in prepared.removed {
        world.despawn(entity);
    }
    let mut bodies = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for body in prepared.bodies {
        let entity = body.retained.unwrap_or_else(|| {
            let [x, y, z] = body.definition.rotation_degrees.map(f32::to_radians);
            world
                .spawn((
                    ArenaBody { key: body.key },
                    RigidBody::Static,
                    Collider::cuboid(
                        body.definition.size[0],
                        body.definition.size[1],
                        body.definition.size[2],
                    ),
                    Position(Vec3::from_array(body.definition.position)),
                    Rotation(Quat::from_euler(EulerRot::XYZ, x, y, z)),
                ))
                .id()
        });
        keys.insert(body.key);
        bodies.insert(
            body.definition.name,
            InstalledBody {
                entity,
                key: body.key,
            },
        );
    }
    // A geometry replacement invalidates only contact metadata. The capsule,
    // vitals and grounded result remain physical state until the next real step.
    for mut player in world.query::<&mut AuthoritativePlayer>().iter_mut(world) {
        if player.snapshot.ground_support.is_some_and(|support| {
            support
                .surface
                .is_none_or(|contact| !keys.contains(&contact.key))
        }) {
            player.snapshot.ground_support = None;
        }
        if player
            .snapshot
            .low_ledge
            .is_some_and(|ledge| !keys.contains(&ledge.edge.key))
        {
            player.snapshot.low_ledge = None;
        }
    }
    world.resource_mut::<Session>().ids = prepared.ids;
    world.insert_resource(InstalledArena {
        definition: prepared.definition,
        bodies,
    });
}

/// Apply validated authoring names to the same physical bodies used by motor queries.
pub(crate) fn set_traversal_barriers(world: &mut World, blocked: &[String]) {
    let bodies: Vec<_> = world
        .resource::<InstalledArena>()
        .bodies
        .iter()
        .map(|(name, body)| (body.entity, blocked.contains(name)))
        .collect();
    for (entity, block_climb) in bodies {
        let mut body = world.entity_mut(entity);
        if block_climb && !body.contains::<TraversalBarrier>() {
            body.insert(TraversalBarrier);
        } else if !block_climb && body.contains::<TraversalBarrier>() {
            body.remove::<TraversalBarrier>();
        }
    }
}

pub(crate) fn route_provenance(
    world: &World,
    player: Entity,
    snapshot: &oren_shared::PlayerSnapshot,
    serial: u64,
    surface: SurfaceKey,
) -> Option<oren_shared::RouteTraversal> {
    let motor = world.get::<oren_characters::sim::CharacterMotor>(player)?;
    let route = motor.mid_route()?;
    let takeoff = snapshot.motion?;
    if takeoff.serial != serial
        || takeoff.change
            != (oren_shared::MotionChange::Takeoff {
                cause: oren_shared::TakeoffCause::Jump,
            })
        || snapshot.grounded
        || snapshot.low_ledge.is_some()
        || world.get::<TraversalBarrier>(route.obstacle).is_some()
    {
        return None;
    }
    let arena_body = world.get::<ArenaBody>(route.obstacle)?;
    let shape = world.get::<Collider>(route.obstacle)?;
    let position = world.get::<Position>(route.obstacle)?.0;
    let rotation = world.get::<Rotation>(route.obstacle)?.0;
    if arena_body.key != surface || !route.matches(shape, position, rotation) {
        return None;
    }
    Some(oren_shared::RouteTraversal {
        actor: snapshot.identity.entity,
        surface,
        takeoff_serial: serial,
        kind: route.kind,
        face: route.face,
        rise_m: route.rise_m,
    })
}

/// Read actual collider shape/pose; data definitions are never a substitute for physics.
pub(crate) fn snapshots(world: &World) -> Result<Vec<SurfaceSnapshot>, SimError> {
    let arena = world.resource::<InstalledArena>();
    let mut result = Vec::with_capacity(arena.bodies.len());
    for (name, installed) in &arena.bodies {
        let body = world
            .get::<ArenaBody>(installed.entity)
            .ok_or(SimError::Invariant("surface entity"))?;
        if body.key != installed.key {
            return Err(SimError::Invariant("surface identity"));
        }
        let position = world
            .get::<Position>(installed.entity)
            .ok_or(SimError::Invariant("surface position"))?;
        let rotation = world
            .get::<Rotation>(installed.entity)
            .ok_or(SimError::Invariant("surface rotation"))?;
        let collider = world
            .get::<Collider>(installed.entity)
            .ok_or(SimError::Invariant("surface collider"))?;
        let cuboid = collider
            .shape_scaled()
            .as_cuboid()
            .ok_or(SimError::Invariant("surface cuboid"))?;
        let snapshot = SurfaceSnapshot {
            key: body.key,
            data_name: name.clone(),
            shape: SurfaceShape::Cuboid {
                size: (cuboid.half_extents * 2.0).to_array(),
            },
            pose: SurfacePose {
                position: position.0.to_array(),
                rotation: rotation.0.to_array(),
            },
        };
        snapshot.validate()?;
        result.push(snapshot);
    }
    result.sort_by_key(|body| body.key.id);
    Ok(result)
}
