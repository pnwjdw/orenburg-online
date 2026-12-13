//! Physical support and balance on roofs and open cargo floors.

use super::VehicleSupport;
use crate::vehicle_chassis::VehicleSuspensionStep;
use avian3d::prelude::{
    AngularVelocity, ComputedCenterOfMass, Forces, Gravity, LinearVelocity, Physics,
    PhysicsSchedule, PhysicsStepSystems, RigidBody, Rotation, WriteRigidBodyForces,
};
use bevy_app::App;
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use bevy_time::Time;
use oren_characters::sim::{CharacterDefinition, CharacterMotor, CharacterMotorStep};
use oren_shared::SurfaceShape;

const PARKED_LIMIT_MPS: f32 = 5.0 / 3.6;
const FLOOR_TOLERANCE_M: f32 = 0.005;
const STANDING_LATERAL_G: f32 = 0.6;
const BRACED_LATERAL_G: f32 = 1.0;

#[derive(Clone, Copy)]
struct BodyMotion {
    linear: Vec3,
    angular: Vec3,
    rotation: Quat,
    centre_of_mass: Vec3,
}

impl BodyMotion {
    fn point_velocity(self, local: Vec3) -> Vec3 {
        self.linear
            + self
                .angular
                .cross(self.rotation * (local - self.centre_of_mass))
    }
}

#[derive(Component, Default)]
pub(super) struct BedMotion {
    current: Option<BodyMotion>,
    previous: Option<BodyMotion>,
}

impl BedMotion {
    fn release_velocity(
        &self,
        local: Vec3,
        dt: f32,
        gravity: Vec3,
        crouched: bool,
    ) -> Option<Vec3> {
        let current = self.current?;
        let previous = self.previous?;
        let former = previous.point_velocity(local);
        let needed = (current.point_velocity(local) - former) / dt - gravity;
        let floor_normal = current.rotation * Vec3::Y;
        let compression = needed.dot(floor_normal);
        let sideways = needed - compression * floor_normal;
        let grip = if crouched {
            BRACED_LATERAL_G
        } else {
            STANDING_LATERAL_G
        };
        let loses_balance = compression <= 0.0
            || sideways.length_squared() > gravity.length_squared() * grip.powi(2);
        (needed.is_finite() && loses_balance).then_some(former)
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        PhysicsSchedule,
        (
            (
                record_bed_motion.after(PhysicsStepSystems::First),
                update_vehicle_support,
            )
                .chain()
                .before(CharacterMotorStep),
            apply_standing_load
                .after(CharacterMotorStep)
                .before(VehicleSuspensionStep),
        ),
    );
}

fn record_bed_motion(
    mut beds: Query<
        (
            &mut BedMotion,
            &LinearVelocity,
            &AngularVelocity,
            &Rotation,
            &ComputedCenterOfMass,
        ),
        With<RigidBody>,
    >,
) {
    for (mut bed, linear, angular, rotation, centre_of_mass) in &mut beds {
        bed.previous = bed.current.replace(BodyMotion {
            linear: linear.0,
            angular: angular.0,
            rotation: rotation.0,
            centre_of_mass: centre_of_mass.0,
        });
    }
}

fn update_vehicle_support(
    vehicles: Query<(&VehicleSupport, &LinearVelocity, Option<&BedMotion>)>,
    mut characters: Query<&mut CharacterMotor>,
    time: Res<Time<Physics>>,
    gravity: Res<Gravity>,
) {
    for mut character in &mut characters {
        let Some((entity, contact)) = character.local_ground_contact() else {
            continue;
        };
        let Ok((vehicle, velocity, motion)) = vehicles.get(entity) else {
            continue;
        };
        let moving = velocity.0.with_y(0.0).length_squared() >= PARKED_LIMIT_MPS.powi(2);
        let inside_bed = matches!(
            vehicle.shape,
            SurfaceShape::Bed(hull)
                if hull.floor_contains((contact - vehicle.centre).to_array(), FLOOR_TOLERANCE_M)
        );
        if inside_bed
            && let Some(inertia) = motion.and_then(|motion| {
                motion.release_velocity(
                    contact,
                    time.delta_secs(),
                    gravity.0,
                    character.state().crouched,
                )
            })
        {
            character.release_cargo_floor(entity, inertia);
        } else {
            character.set_vehicle_support_released(entity, moving && !inside_bed);
        }
    }
}

fn apply_standing_load(
    characters: Query<&CharacterMotor>,
    mut vehicles: Query<Forces, With<VehicleSupport>>,
    definition: Res<CharacterDefinition>,
    gravity: Res<Gravity>,
) {
    let load = gravity.0 * definition.mass;
    for character in &characters {
        let state = character.state();
        let (Some(entity), Some(plane)) = (state.ground_support_entity, state.ground_support)
        else {
            continue;
        };
        if let Ok(mut forces) = vehicles.get_mut(entity) {
            forces.apply_force_at_point(load, Vec3::from_array(plane.point));
        }
    }
}
