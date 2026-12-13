use super::*;
use bevy_math::DVec3;
use oren_vehicles::physics::{
    FixedStep, TireContact,
    wheel::{WheelTorques, advance},
};

pub(in crate::vehicle_chassis) struct Kinematics {
    pub parking: bool,
    pub rotation: Quat,
    pub velocity: Vec3,
    pub angular: Vec3,
    pub center: Vec3,
}

pub(in crate::vehicle_chassis) struct Candidate {
    pub state: RollingWheels,
    pub wheels: [WheelTelemetry; 8],
    pub axle_torque: Vec3,
}

/// Pure wheel trial. No native force or live angular state is changed when
/// any later wheel fails. The chassis velocity is held at the sampled fixed step,
/// matching the native wheel solver's explicit coupling contract.
pub(in crate::vehicle_chassis) fn evaluate(
    state: &RollingWheels,
    chassis: &ChassisConfig,
    body: Kinematics,
    mut wheels: [WheelTelemetry; 8],
    grips: [Option<RoadGrip>; 8],
    step: FixedStep,
) -> Result<Candidate, ChassisError> {
    state.config.validate(chassis)?;
    state.commands.validate(&state.config)?;
    let mut next = state.clone();
    let mut total_axle = DVec3::ZERO;
    let mut total_force = DVec3::ZERO;
    let mut total_moment = DVec3::ZERO;
    for (i, parameters) in state.config.parameters().enumerate() {
        let (drive_nm, brake_capacity_nm, steering) = state.commands.wheel(i);
        let steered_rotation = body.rotation * Quat::from_rotation_y(-steering);
        let desired = steered_rotation * Vec3::NEG_Z;
        let mut forward = Vec3::ZERO;
        let mut right = Vec3::ZERO;
        let mut forward_speed = 0.0;
        let mut right_speed = 0.0;
        let mut road = None;
        let mut friction = None;
        let contact = if wheels[i].status == ContactStatus::Supported {
            let grip = grips[i].ok_or_else(|| {
                ChassisError::Runtime("supported tire has no declared grip".into())
            })?;
            let normal = wheels[i].normal;
            if !normal.is_finite() || (normal.length_squared() - 1.0).abs() > 1e-3 {
                return Err(ChassisError::Runtime("nonunit contact normal".into()));
            }
            let normal = normal.normalize();
            forward = (desired - normal * desired.dot(normal))
                .try_normalize()
                .ok_or_else(|| ChassisError::Runtime("degenerate tire tangent".into()))?;
            right = forward.cross(normal).normalize();
            // Supported bodies are validated Static with zero velocities. Do not
            // silently treat a moving/kinematic platform as a stationary road.
            let point_speed = body.velocity.as_dvec3()
                + body
                    .angular
                    .as_dvec3()
                    .cross(wheels[i].point.as_dvec3() - body.center.as_dvec3());
            forward_speed = point_speed.dot(forward.as_dvec3());
            right_speed = point_speed.dot(right.as_dvec3());
            road = Some(grip.source);
            friction = Some(grip.friction);
            Some(TireContact {
                forward_speed_mps: forward_speed,
                right_speed_mps: right_speed,
                wheel_speed_rad_s: state.speed[i],
                normal_load_n: wheels[i].normal_load_n,
                friction: grip.friction,
            })
        } else {
            None
        };
        let mut result = advance(
            parameters,
            state.speed[i],
            WheelTorques {
                drive_nm,
                brake_capacity_nm,
            },
            contact,
            step,
        )
        .map_err(|e| ChassisError::Runtime(e.to_string()))?;
        if body.parking
            && let Some(contact) = contact
        {
            next.shear[i].apply(
                wheels[i].collider,
                contact,
                parameters,
                brake_capacity_nm,
                step,
                &mut result,
            );
        } else {
            next.shear[i] = parking::Tread::default();
        }
        let angle = state.angle[i] + result.angular_speed_rad_s * step.seconds();
        if !angle.is_finite() {
            return Err(ChassisError::Runtime("wheel angle overflow".into()));
        }
        next.speed[i] = result.angular_speed_rad_s;
        next.angle[i] = angle.rem_euclid(std::f64::consts::TAU);
        let [lateral, normal, back] = result.tire.local_newtons;
        if normal != 0.0 {
            return Err(ChassisError::Runtime("tire returned normal force".into()));
        }
        let tire_force = right.as_dvec3() * lateral - forward.as_dvec3() * back;
        // Ground force is applied at the actual hit. Its moment includes the
        // wheel's angular-momentum change: remove that share from the chassis.
        // Positive scalar omega is about -right, hence the +right correction.
        // This is axial reaction only; gyroscopic steering/unsprung masses are
        // explicitly outside this initial adapter, rather than invented here.
        let axle = if contact.is_some() {
            right
        } else {
            steered_rotation * Vec3::X
        };
        let axle_torque = axle.as_dvec3()
            * (parameters.inertia_kg_m2 * (result.angular_speed_rad_s - state.speed[i])
                / step.seconds());
        wheels[i].force = finite_vec(wheels[i].force.as_dvec3() + tire_force)?;
        wheels[i].rolling = Some(RollingTelemetry {
            previous_speed_rad_s: state.speed[i],
            angular_speed_rad_s: next.speed[i],
            angle_radians: next.angle[i],
            drive_nm,
            brake_capacity_nm,
            steering_radians: steering,
            brake_torque_nm: result.brake_torque_nm,
            balance_residual_nm: result.balance_residual_nm,
            iterations: result.iterations,
            forward,
            right,
            forward_speed_mps: forward_speed,
            right_speed_mps: right_speed,
            road,
            friction,
            tire: result.tire,
            tire_force: finite_vec(tire_force)?,
            axle_torque: finite_vec(axle_torque)?,
        });
        total_axle += axle_torque;
        if wheels[i].status == ContactStatus::Supported {
            total_force += wheels[i].force.as_dvec3();
            total_moment += (wheels[i].point.as_dvec3() - body.center.as_dvec3())
                .cross(wheels[i].force.as_dvec3());
            // Avian forms this cross product in f32 before accumulating it.
            if !(wheels[i].point - body.center)
                .cross(wheels[i].force)
                .is_finite()
            {
                return Err(ChassisError::Runtime("contact moment overflow".into()));
            }
        }
        // Check every prefix too: cancellation must not conceal f32 overflow.
        finite_vec(total_force)?;
        finite_vec(total_moment)?;
        finite_vec(total_moment + total_axle)?;
    }
    Ok(Candidate {
        state: next,
        wheels,
        axle_torque: finite_vec(total_axle)?,
    })
}

fn finite_vec(v: DVec3) -> Result<Vec3, ChassisError> {
    if !v.is_finite() || v.abs().max_element() > f64::from(f32::MAX) {
        return Err(ChassisError::Runtime(
            "force/torque exceeds Avian f32 range".into(),
        ));
    }
    let value = v.as_vec3();
    if !value.is_finite() {
        return Err(ChassisError::Runtime("force conversion overflow".into()));
    }
    Ok(value)
}
