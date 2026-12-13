//! Authoritative capsule paths measured from the obstacle and destination support.

use super::{CharacterDefinition, Work, cast_down, sweep};
use avian3d::prelude::*;
use bevy_ecs::entity::Entity;
use bevy_math::{Dir3, Quat, Vec3};
use oren_shared::{EdgeFace, RouteKind};

const MIN_PULL_UP_HEIGHT_M: f32 = 1.5;
const MAX_PULL_UP_HEIGHT_M: f32 = 2.4;
const PULL_UP_SPEED_MPS: f32 = 2.8;
const MIN_VAULT_HEIGHT_M: f32 = 1.0;
const MAX_VAULT_DEPTH_M: f32 = 0.38;
const VAULT_VERTICAL_SPEED_MPS: f32 = 7.0;

#[derive(Clone, Debug)]
pub(super) struct Route {
    obstacle: Entity,
    obstacle_position: Vec3,
    obstacle_rotation: Quat,
    segments: Vec<Segment>,
    next_target: usize,
    body_yaw: f32,
    finish: Option<(Entity, Vec3)>,
    carry_between_segments: bool,
    pub(super) contact: Option<MidRouteContact>,
}

/// Server-local collider observation captured when a middle route was accepted.
#[derive(Clone, Copy, Debug)]
pub struct MidRouteContact {
    /// Physical collider hit by both the route's side and top probes.
    pub obstacle: Entity,
    /// Accepted thin or broad path through the measured obstacle.
    pub kind: RouteKind,
    /// Approach face of the collider.
    pub face: EdgeFace,
    /// Rise measured by the physical route.
    pub rise_m: f32,
    position: Vec3,
    rotation: Quat,
    half_extents: Vec3,
}

impl MidRouteContact {
    /// Require the accepted upright pose and shape at the instant of publication.
    pub fn matches(self, shape: &Collider, position: Vec3, rotation: Quat) -> bool {
        position == self.position
            && (rotation == self.rotation || rotation == -self.rotation)
            && shape
                .shape_scaled()
                .as_cuboid()
                .is_some_and(|shape| shape.half_extents == self.half_extents)
    }
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    end: Vec3,
    speed: f32,
}

impl Route {
    pub(super) fn plan(
        queries: &MoveAndSlide,
        actor: &Work,
        definition: &CharacterDefinition,
        filter: &SpatialQueryFilter,
        (start, foot_y): (Vec3, f32),
        direction: Vec3,
        is_blocked: &impl Fn(Entity) -> bool,
    ) -> Option<Self> {
        let forward = Dir3::new(direction).ok()?;
        let ray = |origin, direction, distance| {
            queries.spatial_query.cast_ray_predicate(
                origin,
                direction,
                distance,
                true,
                filter,
                &|entity| queries.colliders.contains(entity),
            )
        };
        let radius = definition.radius;
        let skin = definition.skin_width;
        let approach_speed = actor.motor.state.velocity.dot(*forward);
        let carry_speed = approach_speed.clamp(1.8, definition.sprint_speed.max(1.8));
        let reach = radius + 0.45_f32.max(carry_speed * 0.27);
        let wall = ray(
            start.with_y(foot_y + definition.step_height),
            forward,
            reach,
        )?;
        if is_blocked(wall.entity) || wall.normal.y.abs() > 0.45 || wall.normal.dot(*forward) > -0.5
        {
            return None;
        }
        let min_up = definition.max_slope_degrees.to_radians().cos();
        let collider = &actor.collider;
        let top_at = |distance: f32| {
            let origin =
                (start + *forward * distance).with_y(foot_y + MAX_PULL_UP_HEIGHT_M + 4.0 * skin);
            let hit = ray(origin, Dir3::NEG_Y, MAX_PULL_UP_HEIGHT_M)?;
            (hit.entity == wall.entity && hit.normal.y >= min_up)
                .then_some(origin.y - hit.distance - foot_y)
        };
        let wide_distance = wall.distance + radius + 4.0 * skin;
        let pull_up = if wall.distance <= radius + 0.45 {
            top_at(wide_distance)
                .filter(|height| *height > MIN_PULL_UP_HEIGHT_M && *height <= MAX_PULL_UP_HEIGHT_M)
        } else {
            None
        };
        let deck_distance =
            wall.distance + (radius + 4.0 * skin).max(MAX_VAULT_DEPTH_M + 2.0 * skin);
        let running_deck = top_at(deck_distance).filter(|height| {
            approach_speed >= definition.run_speed * 0.9
                && *height > MIN_VAULT_HEIGHT_M
                && *height <= MIN_PULL_UP_HEIGHT_M
        });
        let (segments, finish, mid) = if let Some(height) = pull_up {
            let above = start + Vec3::Y * (height + 3.0 * skin);
            let end = above + *forward * wide_distance;
            let contact = cast_down(
                queries,
                collider,
                end,
                4.0 * skin,
                filter,
                min_up,
                is_blocked,
            )
            .closest_support()?;
            if contact.entity != wall.entity {
                return None;
            }
            (
                vec![
                    Segment {
                        end: above,
                        speed: PULL_UP_SPEED_MPS,
                    },
                    Segment {
                        end,
                        speed: PULL_UP_SPEED_MPS,
                    },
                ],
                None,
                None,
            )
        } else if let Some(height) = running_deck {
            let approach = wall.distance - radius - 4.0 * skin;
            if approach <= skin {
                return None;
            }
            let lift = height + 3.0 * skin;
            let above = start + *forward * approach + Vec3::Y * lift;
            let end = start + *forward * deck_distance + Vec3::Y * lift;
            let contact = cast_down(
                queries,
                collider,
                end,
                4.0 * skin,
                filter,
                min_up,
                is_blocked,
            )
            .closest_support()?;
            if contact.entity != wall.entity {
                return None;
            }
            // Rise during the approach, keeping the existing assisted vertical
            // speed limit. The swept capsule reaches deck clearance before crossing.
            let rise_seconds = (approach / carry_speed).max(lift / VAULT_VERTICAL_SPEED_MPS);
            (
                vec![
                    Segment {
                        end: above,
                        speed: above.distance(start) / rise_seconds,
                    },
                    Segment {
                        end,
                        speed: carry_speed,
                    },
                ],
                Some((contact.entity, *forward * carry_speed)),
                Some((RouteKind::Broad, height)),
            )
        } else {
            let height = top_at(wall.distance + 2.0 * skin)
                .filter(|height| (MIN_VAULT_HEIGHT_M..=MIN_PULL_UP_HEIGHT_M).contains(height))?;
            let rear_probe = wall.distance + MAX_VAULT_DEPTH_M + 2.0 * skin;
            let rear = ray(
                (start + *forward * rear_probe).with_y(foot_y + height - 0.07),
                -forward,
                MAX_VAULT_DEPTH_M + 2.0 * skin,
            )?;
            let rear_distance = rear_probe - rear.distance;
            if rear.entity != wall.entity
                || rear.normal.dot(*forward) < 0.5
                || rear.distance <= 2.0 * skin
                || rear_distance <= wall.distance + skin
            {
                return None;
            }
            let lift = height + 3.0 * skin;
            let approach = (wall.distance - radius - 4.0 * skin).max(0.0);
            let above = start + *forward * approach + Vec3::Y * lift;
            let cross = start + *forward * (rear_distance + radius + 4.0 * skin) + Vec3::Y * lift;
            let descent_seconds = lift / VAULT_VERTICAL_SPEED_MPS;
            let landing_column = cross + *forward * (carry_speed * descent_seconds);
            let contact = cast_down(
                queries,
                collider,
                landing_column,
                lift + definition.step_height,
                filter,
                min_up,
                is_blocked,
            )
            .closest_support()?;
            if contact.entity == wall.entity {
                return None;
            }
            // Stop inside the normal ground probe, with room for the oblique
            // full-capsule sweep to resolve before the next landing step.
            let land = landing_column - Vec3::Y * (contact.distance - 3.5 * skin).max(0.0);
            let rise_seconds = (approach / carry_speed).max(lift / VAULT_VERTICAL_SPEED_MPS);
            (
                vec![
                    Segment {
                        end: above,
                        speed: above.distance(start) / rise_seconds,
                    },
                    Segment {
                        end: cross,
                        speed: carry_speed,
                    },
                    Segment {
                        end: land,
                        speed: land.distance(cross) / descent_seconds,
                    },
                ],
                Some((contact.entity, *forward * carry_speed)),
                Some((RouteKind::Thin, height)),
            )
        };
        let mut previous = start;
        for segment in &segments {
            if !sweep(
                queries,
                collider,
                previous,
                segment.end - previous,
                filter,
                skin,
            ) {
                return None;
            }
            previous = segment.end;
        }
        let (shape, position, rotation, _) = queries.colliders.get(wall.entity).ok()?;
        let contact = mid.and_then(|(kind, rise_m)| {
            if (rotation.0 * Vec3::Y).y < 0.999_999 {
                return None;
            }
            let half_extents = shape.shape_scaled().as_cuboid()?.half_extents;
            let wall_point =
                start.with_y(foot_y + definition.step_height) + *forward * wall.distance;
            let to_local = rotation.0.inverse();
            let face = EdgeFace::from_hit(
                (to_local * (wall_point - position.0)).to_array(),
                (to_local * wall.normal).to_array(),
                half_extents.to_array(),
            )?;
            Some(MidRouteContact {
                obstacle: wall.entity,
                kind,
                face,
                rise_m,
                position: position.0,
                rotation: rotation.0,
                half_extents,
            })
        });
        Some(Self {
            obstacle: wall.entity,
            obstacle_position: position.0,
            obstacle_rotation: rotation.0,
            segments,
            next_target: 0,
            body_yaw: (-forward.x)
                .atan2(-forward.z)
                .rem_euclid(std::f32::consts::TAU),
            finish,
            carry_between_segments: pull_up.is_none() && running_deck.is_some(),
            contact,
        })
    }

    pub(super) fn step(
        mut self,
        actor: &mut Work,
        queries: &MoveAndSlide,
        definition: &CharacterDefinition,
        filter: &SpatialQueryFilter,
        dt: f32,
        is_blocked: &impl Fn(Entity) -> bool,
    ) -> bool {
        let fixed_obstacle =
            queries
                .colliders
                .get(self.obstacle)
                .is_ok_and(|(_, position, rotation, _)| {
                    position.0.distance_squared(self.obstacle_position) < 1e-6
                        && rotation.0.dot(self.obstacle_rotation).abs() > 0.999_999
                });
        let skin = definition.skin_width;
        if actor.motor.state.health <= 0.0 || !fixed_obstacle || is_blocked(self.obstacle) {
            actor.motor.state.velocity.y = actor.motor.state.velocity.y.min(0.0);
            return false;
        }

        let mut position = actor.position;
        let mut displacement = Vec3::ZERO;
        let mut seconds_left = dt;
        loop {
            let segment = self.segments[self.next_target];
            let remaining = segment.end - position;
            let delta = remaining.clamp_length_max(segment.speed * seconds_left);
            if !sweep(queries, &actor.collider, position, delta, filter, skin) {
                actor.motor.state.velocity.y = actor.motor.state.velocity.y.min(0.0);
                return false;
            }
            position += delta;
            displacement += delta;
            if (remaining - delta).length_squared() >= 1e-8 {
                break;
            }
            self.next_target += 1;
            if !self.carry_between_segments || self.next_target == self.segments.len() {
                break;
            }
            // The wide running route can reach its corner within a tick. Sweep
            // the rest of that tick across the lip before committing either part.
            seconds_left -= delta.length() / segment.speed;
            if seconds_left <= f32::EPSILON {
                break;
            }
        }
        actor.position = position;
        actor.motor.state.grounded = false;
        actor.motor.state.body_yaw = self.body_yaw;
        actor.motor.fall_peak = actor
            .motor
            .fall_peak
            .max(actor.position.y - definition.height * 0.5);
        if self.next_target < self.segments.len() {
            actor.motor.state.velocity = displacement / dt;
            actor.motor.traversal = Some(self);
            return true;
        }
        // The ordinary motor confirms actual support and emits the landing on
        // the next step. Preserve approach speed when the planned
        // endpoint has support from the measured landing collider.
        actor.motor.state.velocity = Vec3::ZERO;
        if let Some((expected, exit_velocity)) = self.finish {
            let min_up = definition.max_slope_degrees.to_radians().cos();
            let contact = cast_down(
                queries,
                &actor.collider,
                actor.position,
                4.0 * skin,
                filter,
                min_up,
                is_blocked,
            );
            if contact
                .closest_support()
                .is_some_and(|hit| hit.entity == expected)
            {
                actor.motor.state.velocity = exit_velocity;
                actor.motor.fall_peak = actor.position.y - definition.height * 0.5;
            }
        }
        true
    }
}
