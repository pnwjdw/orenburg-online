use super::*;
use crate::map_collision::MapTerrain;
use bevy_math::Dir3;
use bevy_time::Time;
use oren_vehicles::physics::{FixedStep, SpringContact, spring_force};

type AcceptedStep = (
    [WheelTelemetry; 8],
    Option<RollingWheels>,
    Option<Powertrain>,
    u64,
);

type Bodies<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static PassiveChassis,
        &'static Position,
        &'static Rotation,
        &'static LinearVelocity,
        &'static AngularVelocity,
        &'static ComputedCenterOfMass,
        &'static mut ChassisTelemetry,
        Option<&'static mut RollingWheels>,
        Option<&'static mut Powertrain>,
    ),
>;
type Roads<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static RoadGrip>,
        Option<&'static crate::arena::ArenaBody>,
        Has<VehicleRoad>,
        Option<&'static LinearVelocity>,
        Option<&'static AngularVelocity>,
    ),
    Without<PassiveChassis>,
>;
type Surfaces<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ColliderOf>,
        Option<&'static RigidBody>,
        Has<Sensor>,
        Has<VehicleRoad>,
        Has<crate::arena::ArenaBody>,
        Option<(
            &'static MapTerrain,
            &'static Collider,
            &'static Position,
            &'static Rotation,
        )>,
    ),
>;

#[derive(Clone)]
pub(super) struct Sample {
    entity: Entity,
    config: ChassisConfig,
    position: Vec3,
    rotation: Quat,
    velocity: Vec3,
    angular: Vec3,
    center: Vec3,
    step: u64,
    rolling: Option<RollingWheels>,
    powertrain: Option<Powertrain>,
}

pub(super) fn suspension(
    time: Res<Time<Physics>>,
    spatial: SpatialQuery,
    surfaces: Surfaces,
    roads: Roads,
    surface_catalog: Option<Res<RoadSurfaces>>,
    mut bodies: ParamSet<(Bodies, Query<Forces, With<PassiveChassis>>)>,
    mut samples: Local<Vec<Sample>>,
) {
    samples.clear();
    for (
        entity,
        chassis,
        position,
        rotation,
        velocity,
        angular,
        center,
        telemetry,
        rolling,
        powertrain,
    ) in &mut bodies.p0()
    {
        if telemetry.failure.is_none() {
            samples.push(Sample {
                entity,
                config: chassis.0.clone(),
                position: position.0,
                rotation: rotation.0,
                velocity: velocity.0,
                angular: angular.0,
                center: position.0 + rotation.0 * center.0,
                step: telemetry.step,
                rolling: rolling.as_deref().cloned(),
                powertrain: powertrain.as_deref().cloned(),
            });
        }
    }
    samples.sort_by_key(|sample| sample.entity);
    for sample in samples.iter_mut() {
        let result = (|| -> Result<AcceptedStep, ChassisError> {
            let step = sample
                .step
                .checked_add(1)
                .ok_or_else(|| ChassisError::Runtime("chassis step exhausted".into()))?;
            let time_step = FixedStep::new(time.delta_secs_f64())
                .map_err(|e| ChassisError::Runtime(e.to_string()))?;
            if !sample.position.is_finite()
                || !sample.rotation.is_finite()
                || (sample.rotation.length_squared() - 1.0).abs() > 1e-3
                || !sample.velocity.is_finite()
                || !sample.angular.is_finite()
                || !sample.center.is_finite()
            {
                return Err(ChassisError::Runtime(
                    "nonfinite authoritative state".into(),
                ));
            }
            let mut wheels = [WheelTelemetry::default(); 8];
            let mut radii = [0.0; 8];
            let count = sample.config.wheel_count();
            for (index, (mount, radius)) in sample.config.wheel_geometry().enumerate() {
                wheels[index] = wheel(sample, mount, radius, &spatial, &surfaces)?;
                radii[index] = radius;
            }
            let mut next_rolling = None;
            let mut next_powertrain = None;
            let mut axle_torque = Vec3::ZERO;
            let mut drag = Vec3::ZERO;
            if let Some(mut rolling) = sample.rolling.take() {
                let mut grips = [None; 8];
                for (i, wheel) in wheels[..count].iter().enumerate() {
                    if wheel.status == ContactStatus::Supported {
                        grips[i] = Some(rolling.grip_on(
                            i,
                            road_grip(wheel, &surfaces, &roads, surface_catalog.as_deref())?,
                        ));
                    }
                }
                if let Some(powertrain) = sample.powertrain.take() {
                    let contact_torques = std::array::from_fn(|index| {
                        grips[index].map(|grip| {
                            grip.longitudinal_coefficient()
                                * wheels[index].normal_load_n
                                * f64::from(radii[index])
                        })
                    });
                    let (next, commands, resistance) = powertrain.evaluate(
                        &rolling,
                        sample.rotation,
                        sample.velocity,
                        sample.angular,
                        time_step,
                        super::powertrain::TireLoads {
                            contact_torques,
                            normal_load_n: std::array::from_fn(|i| wheels[i].normal_load_n),
                        },
                    )?;
                    rolling.drive_with(commands)?;
                    next_powertrain = Some(next);
                    drag = resistance;
                }
                let candidate = rolling::evaluate(
                    &rolling,
                    &sample.config,
                    rolling::Kinematics {
                        parking: next_powertrain.as_ref().is_some_and(Powertrain::parking),
                        rotation: sample.rotation,
                        velocity: sample.velocity,
                        angular: sample.angular,
                        center: sample.center,
                    },
                    wheels,
                    grips,
                    time_step,
                )?;
                wheels = candidate.wheels;
                axle_torque = candidate.axle_torque;
                next_rolling = Some(candidate.state);
            }
            // All contacts, native wheel results, f32 conversions and the
            // telemetry counter have succeeded before the first physical write.
            let mut force_query = bodies.p1();
            let mut force = force_query.get_mut(sample.entity).map_err(|_| {
                ChassisError::Runtime("missing prepared Avian force components".into())
            })?;
            for wheel in &wheels[..count] {
                if wheel.status == ContactStatus::Supported {
                    force.apply_force_at_point(wheel.force, wheel.point);
                }
            }
            if next_rolling.is_some() {
                force.apply_torque(axle_torque);
            }
            if next_powertrain.is_some() {
                force.apply_force(drag);
            }
            Ok((wheels, next_rolling, next_powertrain, step))
        })();
        if let Ok((_, _, _, _, _, _, _, mut telemetry, rolling, powertrain)) =
            bodies.p0().get_mut(sample.entity)
        {
            match result {
                Ok((wheels, next, next_powertrain, step)) => {
                    telemetry.step = step;
                    telemetry.dt_seconds = time.delta_secs_f64();
                    let [fl, fr, rl, rr, ml, mr, mfl, mfr] = wheels;
                    telemetry.wheels = [fl, fr, rl, rr];
                    telemetry.middle = (sample.config.middle_axle.is_some()).then_some([ml, mr]);
                    telemetry.front_middle =
                        (sample.config.front_middle_axle.is_some()).then_some([mfl, mfr]);
                    if let (Some(mut actual), Some(next)) = (rolling, next) {
                        *actual = next;
                    }
                    if let (Some(mut actual), Some(next)) = (powertrain, next_powertrain) {
                        *actual = next;
                    }
                }
                Err(error) => telemetry.failure = Some(error.to_string()),
            }
        }
    }
}

fn road_grip(
    wheel: &WheelTelemetry,
    surfaces: &Surfaces,
    roads: &Roads,
    catalog: Option<&RoadSurfaces>,
) -> Result<RoadGrip, ChassisError> {
    let collider = wheel
        .collider
        .ok_or_else(|| ChassisError::Runtime("supported tire has no collider".into()))?;
    let (owner, _, _, _, _, _) = surfaces
        .get(collider)
        .map_err(|_| ChassisError::Runtime("supported collider disappeared".into()))?;
    let body = owner.map_or(collider, |owner| owner.body);
    let (grip, arena, explicit, velocity, angular) = roads
        .get(body)
        .map_err(|_| ChassisError::Runtime("static road body disappeared".into()))?;
    if velocity.is_some_and(|v| v.0 != Vec3::ZERO) || angular.is_some_and(|v| v.0 != Vec3::ZERO) {
        return Err(ChassisError::Runtime(
            "moving road is outside static wheel adapter".into(),
        ));
    }
    if let Some(material) = wheel.map_material {
        let catalog = catalog
            .ok_or_else(|| ChassisError::Runtime("missing verified map traction catalog".into()))?;
        return rolling::map_grip(catalog, body, material);
    }
    if let (Some(catalog), Some(arena)) = (catalog, arena) {
        return rolling::catalog_grip(catalog, body, arena.key);
    }
    let grip = grip.ok_or_else(|| {
        ChassisError::Runtime("static road has no explicit tire coefficients".into())
    })?;
    rolling::checked_grip(grip, body, arena.map(|a| a.key), explicit)
}

fn wheel(
    sample: &Sample,
    mount: [f32; 3],
    radius: f32,
    spatial: &SpatialQuery,
    surfaces: &Surfaces,
) -> Result<WheelTelemetry, ChassisError> {
    let up = sample.rotation * Vec3::Y;
    let direction =
        Dir3::new(-up).map_err(|_| ChassisError::Runtime("invalid suspension axis".into()))?;
    let origin = sample.position + sample.rotation * Vec3::from_array(mount);
    let max_distance = sample.config.spring.maximum_length_m as f32 + radius;
    let filter = SpatialQueryFilter::from_excluded_entities([sample.entity]);
    let hit =
        spatial.cast_ray_predicate(origin, direction, max_distance, true, &filter, &|entity| {
            // All physical blockers remain eligible. Source/slope classification is
            // performed AFTER the nearest hit, never through a closer wall.
            let Ok((owner, _, sensor, _, _, _)) = surfaces.get(entity) else {
                return false;
            };
            !sensor && owner.is_none_or(|owner| owner.body != sample.entity)
        });
    let Some(hit) = hit else {
        return Ok(WheelTelemetry {
            origin,
            ..Default::default()
        });
    };
    let point = origin + *direction * hit.distance;
    let mut telemetry = WheelTelemetry {
        origin,
        point,
        normal: hit.normal,
        collider: Some(hit.entity),
        length_m: f64::from(hit.distance - radius),
        ..Default::default()
    };
    if !point.is_finite()
        || !hit.normal.is_finite()
        || !hit.distance.is_finite()
        || hit.distance < 0.0
    {
        return Err(ChassisError::Runtime("invalid ray hit".into()));
    }
    if hit.distance <= f32::EPSILON {
        telemetry.status = ContactStatus::Inside;
        return Ok(telemetry);
    }
    let alignment = hit.normal.dot(up);
    if hit.normal.y < sample.config.minimum_normal_y || alignment <= 0.2 {
        telemetry.status = ContactStatus::Steep;
        return Ok(telemetry);
    }
    let (owner, body, _, road, arena, map_face) = surfaces
        .get(hit.entity)
        .map_err(|_| ChassisError::Runtime("missing closest collider".into()))?;
    let owner = owner.map_or(hit.entity, |owner| owner.body);
    let parent = surfaces.get(owner).ok();
    let rigid = body.or_else(|| parent.as_ref().and_then(|(_, body, _, _, _, _)| *body));
    if let Some((map, collider, position, rotation)) = map_face {
        telemetry.map_material = map.wheel_material(
            collider,
            position,
            rotation,
            origin,
            *direction,
            hit.distance,
        );
    }
    let declared = road
        || arena
        || telemetry.map_material.is_some()
        || parent.is_some_and(|(_, _, _, road, arena, _)| road || arena);
    if rigid != Some(&RigidBody::Static) || !declared {
        telemetry.status = ContactStatus::Unsupported;
        return Ok(telemetry);
    }
    if telemetry.length_m < 0.0 {
        telemetry.status = ContactStatus::Inside;
        return Ok(telemetry);
    }
    // Derivative of the ray/plane intersection, including chassis angular
    // motion. Static support velocity is exactly zero in this scoped phase.
    let relative_velocity = sample.velocity + sample.angular.cross(point - sample.center);
    let rate = f64::from(hit.normal.dot(relative_velocity) / alignment);
    let spring = spring_force(
        sample.config.spring,
        Some(SpringContact {
            length_m: telemetry.length_m,
            extension_speed_mps: rate,
        }),
    )
    .map_err(|e| ChassisError::Runtime(e.to_string()))?;
    // Ray travel and damping follow the suspension axis. The road's support
    // acts along its normal; tire forces supply the tangential reaction.
    let normal_load = spring.support_n * f64::from(alignment);
    let force = hit.normal * normal_load as f32;
    if !force.is_finite() {
        return Err(ChassisError::Runtime("spring force overflow".into()));
    }
    telemetry.status = ContactStatus::Supported;
    telemetry.compression_m = spring.compression_m;
    telemetry.extension_speed_mps = rate;
    telemetry.support_n = spring.support_n;
    telemetry.normal_load_n = normal_load;
    telemetry.force = force;
    telemetry.bottomed_out = spring.bottomed_out;
    Ok(telemetry)
}
