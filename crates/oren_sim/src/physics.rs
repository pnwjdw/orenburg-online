//! Physics follows authoritative steps, never wall time, render frames or day speed.

use crate::map_collision::runtime::walk_guard;
use avian3d::prelude::{Gravity, PhysicsPlugins, PhysicsSystems};
use bevy_app::{App, FixedUpdate, Plugin, TaskPoolPlugin};
use bevy_ecs::prelude::*;
use bevy_math::Vec3;
use bevy_time::{Fixed, Time, TimePlugin};
use oren_characters::sim::{CharacterDefinition, CharacterPlugin, DefinitionError};

/// Server-only physics configured for the same externally stepped schedule as intentions.
#[derive(Clone)]
pub struct AuthoritativePhysicsPlugin {
    characters: CharacterPlugin,
    gravity: f32,
}

impl AuthoritativePhysicsPlugin {
    /// Validate physical data before installing world resources or plugins.
    pub fn new(definition: CharacterDefinition) -> Result<Self, DefinitionError> {
        let gravity = definition.gravity;
        Ok(Self {
            characters: CharacterPlugin::new(definition)?,
            gravity,
        })
    }
}

impl Plugin for AuthoritativePhysicsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<TaskPoolPlugin>() {
            app.add_plugins(TaskPoolPlugin::default());
        }
        if !app.is_plugin_added::<TimePlugin>() {
            app.add_plugins(TimePlugin);
        }
        app.add_plugins(self.characters.clone())
            .insert_resource(Time::<Fixed>::from_hz(oren_shared::SIMULATION_HZ.into()))
            .insert_resource(Gravity(Vec3::NEG_Y * self.gravity))
            .add_plugins(PhysicsPlugins::new(FixedUpdate))
            .add_systems(
                FixedUpdate,
                (
                    bevy_ecs::message::message_update_system.before(super::CoreIntentStep),
                    advance_clock.before(PhysicsSystems::First),
                ),
            )
            .configure_sets(
                FixedUpdate,
                super::CoreIntentStep.before(PhysicsSystems::First),
            );
    }
}

fn advance_clock(mut fixed: ResMut<Time<Fixed>>, mut time: ResMut<Time>) {
    let step = fixed.timestep();
    fixed.advance_by(step);
    *time = fixed.as_generic();
}

pub(crate) fn apply_definition(world: &mut World, definition: CharacterDefinition) {
    world.insert_resource(Gravity(Vec3::NEG_Y * definition.gravity));
    world.insert_resource(definition);
}

pub(crate) fn install_player_physics(app: &mut App) {
    app.init_resource::<walk_guard::WalkGuard>().add_systems(
        FixedUpdate,
        (
            copy_motor_intentions
                .after(super::CoreIntentStep)
                .before(PhysicsSystems::First),
            super::vehicle_world::riding::before_physics
                .after(copy_motor_intentions)
                .before(PhysicsSystems::First),
            walk_guard::hold
                .after(super::vehicle_world::riding::before_physics)
                .before(PhysicsSystems::First),
            walk_guard::release
                .after(PhysicsSystems::Last)
                .before(copy_motor_snapshot),
            copy_motor_snapshot
                .after(PhysicsSystems::Last)
                .after(super::EnvironmentStep),
            super::vehicle_world::riding::after_physics.after(copy_motor_snapshot),
            super::interactions::follow.after(copy_motor_snapshot),
        ),
    );
}

fn copy_motor_intentions(
    definition: Res<CharacterDefinition>,
    objects: Res<super::interactions::Objects>,
    spatial: avian3d::prelude::SpatialQuery,
    mut players: Query<(
        Entity,
        &super::AuthoritativePlayer,
        &mut oren_characters::sim::MotorInput,
    )>,
) {
    for (entity, player, mut motor_input) in &mut players {
        motor_input.intent = player.motor_intent();
        motor_input.jump_pressed = player.pressed_inputs().jump;
        super::interactions::adjust_motor(
            &objects,
            player,
            &definition,
            &mut motor_input,
            entity,
            &spatial,
        );
    }
}

type ContactSurfaces = (
    &'static avian3d::prelude::Position,
    &'static avian3d::prelude::Rotation,
    Option<&'static super::arena::ArenaBody>,
    Option<&'static super::vehicle_world::VehicleSupport>,
    Option<&'static super::map_collision::MapTerrain>,
);

fn copy_motor_snapshot(
    definition: Res<CharacterDefinition>,
    clock: Res<oren_env::Environment>,
    mut outputs: ResMut<super::Outputs>,
    mut fault: ResMut<super::CoreFault>,
    surfaces: Query<ContactSurfaces>,
    objects: Query<(), With<super::interactions::ObjectBody>>,
    mut players: Query<(
        &mut super::AuthoritativePlayer,
        &oren_characters::sim::CharacterMotor,
        &avian3d::prelude::Position,
        &avian3d::prelude::Collider,
    )>,
) {
    for (mut player, motor, position, collider) in &mut players {
        let state = motor.state();
        let ground_support = (|| -> Result<_, super::SimError> {
            match (state.ground_support, state.ground_support_entity) {
                (None, None) => Ok(None),
                (Some(mut plane), Some(entity)) => {
                    if objects.contains(entity) {
                        return Ok(None);
                    }
                    let (position, rotation, arena, vehicle, terrain) = surfaces
                        .get(entity)
                        .map_err(|_| super::SimError::Invariant("ground support surface"))?;
                    if terrain.is_some() && arena.is_none() && vehicle.is_none() {
                        // The physical capsule has real map support. V16 names cuboids,
                        // and a terrain triangle must never borrow one of their IDs.
                        return Ok(None);
                    }
                    let (key, pose) = match (arena, vehicle) {
                        (Some(body), None) => (
                            body.key,
                            oren_shared::SurfacePose {
                                position: position.0.to_array(),
                                rotation: rotation.0.to_array(),
                            },
                        ),
                        (None, Some(vehicle)) => (vehicle.key(), vehicle.pose(position, rotation)),
                        _ => return Err(super::SimError::Invariant("ground support kind")),
                    };
                    plane.surface = Some(oren_shared::SurfaceContact {
                        key,
                        local_point: pose.local_point(plane.point)?,
                        local_normal: pose.local_normal(plane.normal)?,
                    });
                    oren_shared::Validate::validate(&plane)?;
                    Ok(Some(plane))
                }
                _ => Err(super::SimError::Invariant(
                    "ground support identity pairing",
                )),
            }
        })();
        let ground_support = match ground_support {
            Ok(support) => support,
            Err(error) => {
                fault.0 = Some(error);
                return;
            }
        };
        for change in state.motion_changes.into_iter().flatten() {
            let previous = player.snapshot.motion.map_or(0, |motion| motion.serial);
            let Some(serial) = previous.checked_add(1) else {
                fault.0 = Some(super::SimError::Invariant("motion serial exhausted"));
                return;
            };
            let transition = oren_shared::MotionTransition {
                serial,
                tick: clock.tick(),
                change,
            };
            if let Err(error) = oren_shared::Validate::validate(&transition) {
                fault.0 = Some(error.into());
                return;
            }
            player.snapshot.motion = Some(transition);
            outputs.0.push_back(oren_shared::ServerMessage::Event(
                oren_shared::GameEvent::MotionTransition {
                    entity: player.snapshot.identity.entity,
                    transition,
                },
            ));
        }
        player.snapshot.standing_height = definition.height;
        player.snapshot.position = position.0.to_array();
        player.snapshot.velocity = motor.snapshot_velocity().to_array();
        player.snapshot.body_yaw = state.body_yaw;
        player.snapshot.health = state.health;
        player.snapshot.water = motor.water_state();
        if player
            .snapshot
            .water
            .is_some_and(|water| water.mode != oren_shared::WaterMode::Wading)
        {
            player.snapshot.motion = None;
        }
        player.snapshot.armour = state.armour;
        player.snapshot.grounded = state.grounded;
        player.snapshot.ground_support = ground_support;
        // A candidate can only become a network stamp when it belongs to an
        // authoritative arena cuboid with an exact current geometry revision.
        player.snapshot.low_ledge = motor.low_ledge().and_then(|ledge| {
            let (position, rotation, Some(body), None, None) = surfaces.get(ledge.obstacle).ok()?
            else {
                return None;
            };
            let pose = oren_shared::SurfacePose {
                position: position.0.to_array(),
                rotation: rotation.0.to_array(),
            };
            Some(oren_shared::LowLedgeTraversal {
                edge: oren_shared::SurfaceContact {
                    key: body.key,
                    local_point: pose.local_point(ledge.edge_point.to_array()).ok()?,
                    local_normal: pose.local_normal(ledge.face_normal.to_array()).ok()?,
                },
                height_m: ledge.height_m,
                phase: ledge.phase,
            })
        });
        // Bind the wire identity once, at the accepted route's own takeoff.
        // Subsequent snapshots revalidate it and can never adopt a newer revision.
        match (motor.mid_route(), player.snapshot.motion) {
            (Some(route), Some(takeoff))
                if takeoff.tick == clock.tick()
                    && takeoff.change
                        == (oren_shared::MotionChange::Takeoff {
                            cause: oren_shared::TakeoffCause::Jump,
                        }) =>
            {
                player.route_surface = surfaces.get(route.obstacle).ok().and_then(|found| {
                    let (_, _, Some(body), None, None) = found else {
                        return None;
                    };
                    Some((takeoff.serial, body.key))
                });
            }
            (None, _) => player.route_surface = None,
            _ => {}
        }
        player.snapshot.crouched = state.crouched;
        player.snapshot.stamina = state.stamina;
        if let Some(capsule) = collider.shape().as_capsule() {
            player.snapshot.capsule_height = 2.0 * (capsule.half_height() + capsule.radius);
            player.snapshot.capsule_radius = capsule.radius;
        }
    }
}
