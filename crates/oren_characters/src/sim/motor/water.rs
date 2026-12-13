//! The streamed map owns the water footprint. The motor consumes only a verified
//! bed/surface pair, then uses the regular Avian sweep for all three axes.

use super::*;
use oren_shared::{WaterMode, WaterState};

const SURFACE_OFFSET: f32 = 0.48;
const DIVE_MARGIN: f32 = 0.24;
const AIR_SECONDS: f32 = 24.;
const REFILL_SECONDS: f32 = 5.;
const HEALTH_PER_SECOND: f32 = 8.;

#[derive(Clone, Copy, Debug)]
pub(super) struct Contact {
    column: Option<(f32, f32)>,
    sample: Option<WaterState>,
    oxygen: f32,
    ascend: bool,
}

impl Default for Contact {
    fn default() -> Self {
        Self {
            column: None,
            sample: None,
            oxygen: 1.,
            ascend: false,
        }
    }
}

impl CharacterMotor {
    /// Update the live water volume before the fixed step, or clear it on dry ground.
    /// The caller verifies tile ownership, water geometry and underlying collision.
    pub fn set_water_column(&mut self, values: Option<(f32, f32)>) {
        self.water.column = values.filter(|&(surface, bed)| {
            surface.is_finite() && bed.is_finite() && surface > bed && surface - bed <= 100_000.
        });
    }
    /// The movement and remaining air from the last completed motor step.
    pub fn water_state(&self) -> Option<WaterState> {
        self.water.sample
    }
    /// Remaining breath, including the recovery interval on a dry bank.
    pub fn oxygen(&self) -> f32 {
        self.water.oxygen
    }
    /// Restore the air reserve only. The runtime verifies the column independently.
    pub fn restore_oxygen(&mut self, value: f32) -> Result<(), DefinitionError> {
        if !(0.0..=1.0).contains(&value) {
            return Err(DefinitionError::Invalid("oxygen"));
        }
        self.water.oxygen = value;
        if let Some(sample) = self.water.sample.as_mut() {
            sample.oxygen = value;
        }
        Ok(())
    }
}

fn breathe(motor: &mut CharacterMotor, under: bool, dt: f32) {
    let oxygen = &mut motor.water.oxygen;
    if under {
        *oxygen = (*oxygen - dt / AIR_SECONDS).max(0.);
        if *oxygen == 0. {
            motor.state.health = (motor.state.health - dt * HEALTH_PER_SECOND).max(0.);
        }
    } else {
        *oxygen = (*oxygen + dt / REFILL_SECONDS).min(1.);
    }
}

pub(super) fn advance(
    actor: &mut Work,
    def: &CharacterDefinition,
    queries: &MoveAndSlide,
    filter: &SpatialQueryFilter,
    dt: f32,
) -> bool {
    let previous = actor.motor.water.sample.take();
    let height = if actor.motor.state.crouched {
        def.crouch_height
    } else {
        def.height
    };
    let feet = actor.position.y - height * 0.5;
    let Some((surface, bed)) = actor.motor.water.column.filter(|&(surface, bed)| {
        // A bridge or an airborne capsule above the water footprint stays dry.
        feet < surface && actor.position.y >= bed && actor.motor.state.health > 0.
    }) else {
        actor.motor.water.ascend = false;
        breathe(&mut actor.motor, false, dt);
        return false;
    };
    let depth = surface - bed;
    let free = previous.is_some_and(|s| s.mode != WaterMode::Wading);
    let cutoff = def.height * 0.5 + SURFACE_OFFSET + def.skin_width;
    let can_float = depth >= cutoff + if free { -0.10 } else { 0.06 };
    if !can_float || (!free && feet > surface - def.height * 0.53) {
        let under = actor.position.y + height * 0.39 < surface;
        breathe(&mut actor.motor, under, dt);
        if actor.motor.state.grounded {
            actor.motor.water.sample = Some(WaterState {
                mode: WaterMode::Wading,
                surface_y: surface,
                depth_m: depth,
                oxygen: actor.motor.water.oxygen,
            });
            let input = &mut actor.input.intent;
            input.crouch = false;
            input.sprint = false;
            actor.input.jump_pressed = false;
            let drag = 1. - 0.58 * (depth / cutoff).clamp(0., 1.);
            input.movement = input.movement.map(|n| n * drag);
        }
        // Keep ordinary support, stairs, slopes and contact handling on a shallow bed.
        return false;
    }
    let input = actor.input.intent;
    let mut position = actor.position;
    let height = resize_capsule(actor, def, queries, filter, &mut position, false);
    let mut velocity = actor.motor.state.velocity;
    // A brief Space press is enough to surface even if C is still held.
    // Releasing C arms the next deliberate dive.
    actor.motor.water.ascend =
        input.crouch && (actor.motor.water.ascend || input.jump || actor.input.jump_pressed);
    let dive = input.crouch && !actor.motor.water.ascend && depth >= def.height + DIVE_MARGIN;
    let near_surface = surface - SURFACE_OFFSET;
    let floor = bed + height * 0.5 + def.skin_width + 0.07;
    let target_y = if dive { floor } else { floor.max(near_surface) };
    let running = input.sprint && !dive;
    let pace = if dive {
        1.30
    } else if running {
        2.10
    } else {
        1.55
    };
    let direction = Quat::from_rotation_y(input.view_yaw)
        * Vec3::new(input.movement[0], 0., -input.movement[1]);
    let horizontal = velocity.with_y(0.);
    let propulsion = horizontal + (direction * pace - horizontal).clamp_length_max(4.5 * dt);
    let rise = ((target_y - position.y) * 4.0).clamp(-1.45, 1.8);
    // Soften the first water impact without snapping a falling capsule to the surface.
    velocity = propulsion.with_y(velocity.y.clamp(-2.2, 2.2));
    velocity.y += (rise - velocity.y).clamp(-6. * dt, 6. * dt);
    let config = MoveAndSlideConfig {
        skin_width: def.skin_width,
        ..Default::default()
    };
    let moved = queries.move_and_slide(
        &actor.collider,
        position,
        Quat::IDENTITY,
        velocity,
        std::time::Duration::from_secs_f32(dt),
        &config,
        filter,
        |_| MoveAndSlideHitResponse::Accept,
    );
    actor.position = moved.position;
    let motor = &mut actor.motor;
    motor.state.velocity = moved.projected_velocity;
    motor.state.grounded = false;
    motor.state.body_yaw = body_yaw(
        motor.state.body_yaw,
        input.view_yaw,
        (direction.length_squared() > 0.0001).then_some(input.movement),
        false,
        dt,
    );
    motor.airborne = false;
    motor.roll_remaining = 0.;
    motor.fall_peak = f32::NEG_INFINITY;
    motor.support = None;
    motor.released_support = None;
    motor.traversal = None;
    motor.mesh_step = None;
    motor.low_ledge = None;
    motor.ground_stop_speed = None;
    let submerged = actor.position.y + height * 0.39 < surface;
    breathe(motor, submerged, dt);
    motor.water.sample = Some(WaterState {
        mode: if dive || submerged {
            WaterMode::Diving
        } else {
            WaterMode::Swimming
        },
        surface_y: surface,
        depth_m: depth,
        oxygen: motor.water.oxygen,
    });
    true
}
