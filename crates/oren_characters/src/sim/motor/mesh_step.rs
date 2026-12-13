//! Short swept crossing of a low terrain mesh edge under held movement input.

use super::{GroundProbe, probe_ground, sweep};
use crate::sim::CharacterDefinition;
use avian3d::prelude::{Collider, MoveAndSlide, ShapeHitData, SpatialQueryFilter};
use bevy_ecs::entity::Entity;
use bevy_math::{Quat, Vec3};

const MAX_TICKS: u8 = 4;
const MIN_ALIGNMENT: f32 = 0.98;
const POSITION_TOLERANCE_M: f32 = 0.002;

#[derive(Clone, Copy, Debug)]
pub(super) struct MeshStep {
    obstacle: Entity,
    obstacle_position: Vec3,
    obstacle_rotation: Quat,
    origin_floor: Entity,
    origin_position: Vec3,
    origin_rotation: Quat,
    origin_floor_y: f32,
    expected_position: Vec3,
    destination: Vec3,
    apex_y: f32,
    heading: Vec3,
    remaining_ticks: u8,
}

pub(super) struct Context<'a, 'w, 's, Blocked> {
    pub queries: &'a MoveAndSlide<'w, 's>,
    pub capsule: &'a Collider,
    pub definition: &'a CharacterDefinition,
    pub filter: &'a SpatialQueryFilter,
    pub blocked: &'a Blocked,
    pub height: f32,
    pub min_up: f32,
}

pub(super) struct Movement {
    pub position: Vec3,
    pub pending: Option<MeshStep>,
    pub landing: Option<GroundProbe>,
}

impl<Blocked: Fn(Entity) -> bool> Context<'_, '_, '_, Blocked> {
    fn clear(&self, from: Vec3, to: Vec3, skin: f32) -> bool {
        sweep(
            self.queries,
            self.capsule,
            from,
            to - from,
            self.filter,
            skin,
        )
    }

    fn occupied(&self, at: Vec3) -> bool {
        self.queries
            .spatial_query
            .shape_intersections(self.capsule, at, Quat::IDENTITY, self.filter)
            .into_iter()
            .any(|entity| self.queries.colliders.contains(entity))
    }

    fn support(&self, from: Vec3, distance: f32) -> GroundProbe {
        probe_ground::<false>(
            self.queries,
            self.capsule,
            from,
            distance,
            self.filter,
            self.min_up,
            self.blocked,
        )
    }

    fn rise_allowed(&self, top: ShapeHitData, obstacle: Entity, floor: f32) -> bool {
        top.entity == obstacle
            && !(self.blocked)(obstacle)
            && (self.definition.skin_width..=self.definition.step_height + 0.0001)
                .contains(&(top.point1.y - floor))
    }
}

impl MeshStep {
    pub fn follows(&self, motion: Vec3) -> bool {
        motion
            .try_normalize()
            .is_some_and(|direction| direction.dot(self.heading) >= MIN_ALIGNMENT)
    }
    pub fn obstacle(&self) -> Entity {
        self.obstacle
    }
    pub fn plan<Blocked: Fn(Entity) -> bool>(
        context: &Context<'_, '_, '_, Blocked>,
        start: Vec3,
        floor: ShapeHitData,
        obstacle: Entity,
        motion: Vec3,
        dt: f32,
    ) -> Option<Self> {
        let (shape, obstacle_position, obstacle_rotation, _) =
            context.queries.colliders.get(obstacle).ok()?;
        if shape.shape_scaled().as_trimesh().is_none() || (context.blocked)(obstacle) {
            return None;
        }
        let heading = motion.try_normalize()?;
        let def = context.definition;
        let per_tick = motion.length() * dt;
        let (_, origin_position, origin_rotation, _) =
            context.queries.colliders.get(floor.entity).ok()?;
        let maximum_reach = (def.radius * 0.4).min(def.step_height);
        let skin = def.skin_width;
        let probe_y = start.y + def.step_height + skin;
        let floor_y = floor.point1.y;
        for steps in 1..=MAX_TICKS {
            let reach = (per_tick * f32::from(steps)).min(maximum_reach);
            let horizontal_goal = start + heading * reach;
            let scan = horizontal_goal.with_y(probe_y);
            let Some(top) = context
                .support(scan, def.step_height + 2.0 * skin)
                .closest_support()
                .filter(|&top| context.rise_allowed(top, obstacle, floor_y))
            else {
                continue;
            };
            let destination = scan - Vec3::Y * (top.distance - skin).max(0.0);
            let apex_y = (top.point1.y + context.height * 0.5 + skin).max(start.y);
            let raised = start.with_y(apex_y);
            let above_goal = destination.with_y(apex_y);
            if apex_y - start.y > def.step_height + 0.0001
                || !context.clear(start, raised, skin * 0.5)
                || !context.clear(raised, above_goal, skin * 0.5)
                || !context.clear(above_goal, destination, skin * 0.25)
            {
                continue;
            }
            return Some(Self {
                obstacle,
                obstacle_position: obstacle_position.0,
                obstacle_rotation: obstacle_rotation.0,
                origin_floor: floor.entity,
                origin_position: origin_position.0,
                origin_rotation: origin_rotation.0,
                origin_floor_y: floor_y,
                expected_position: start,
                destination,
                apex_y,
                heading,
                remaining_ticks: MAX_TICKS,
            });
        }
        None
    }

    pub fn advance<Blocked: Fn(Entity) -> bool>(
        mut self,
        context: &Context<'_, '_, '_, Blocked>,
        start: Vec3,
        motion: Vec3,
        dt: f32,
    ) -> Option<Movement> {
        let (shape, obstacle_position, obstacle_rotation, _) =
            context.queries.colliders.get(self.obstacle).ok()?;
        if shape.shape_scaled().as_trimesh().is_none()
            || obstacle_position.0 != self.obstacle_position
            || obstacle_rotation.0 != self.obstacle_rotation
            || start.distance_squared(self.expected_position) > POSITION_TOLERANCE_M.powi(2)
            || !self.follows(motion)
            || self.remaining_ticks == 0
        {
            return None;
        }
        let (_, floor_position, floor_rotation, _) =
            context.queries.colliders.get(self.origin_floor).ok()?;
        if floor_position.0 != self.origin_position
            || floor_rotation.0 != self.origin_rotation
            || (self.remaining_ticks < MAX_TICKS && context.occupied(start))
        {
            return None;
        }
        let skin = context.definition.skin_width;
        let above_goal = self.destination.with_y(self.apex_y);
        let top = context
            .support(
                above_goal,
                (above_goal.y - self.destination.y).max(0.0) + 4.0 * skin,
            )
            .closest_support()?;
        if !context.rise_allowed(top, self.obstacle, self.origin_floor_y) {
            return None;
        }
        let expected_end = above_goal - Vec3::Y * (top.distance - skin).max(0.0);
        if (expected_end.y - self.destination.y).abs() > skin * 0.5 {
            return None;
        }
        let raised = start.with_y(self.apex_y);
        let per_tick = motion.length() * dt;
        let remaining = above_goal - raised;
        let moving = raised + remaining.clamp_length_max(per_tick);
        if !context.clear(start, raised, skin * 0.5) || !context.clear(raised, moving, skin * 0.5) {
            return None;
        }
        if remaining.length() <= per_tick {
            if !context.clear(above_goal, expected_end, skin * 0.25) {
                return None;
            }
            let landing = context.support(expected_end, 4.0 * skin + 0.01);
            if !landing
                .closest_support()
                .is_some_and(|hit| context.rise_allowed(hit, self.obstacle, self.origin_floor_y))
            {
                return None;
            }
            return Some(Movement {
                position: expected_end,
                pending: None,
                landing: Some(landing),
            });
        }
        self.remaining_ticks -= 1;
        if self.remaining_ticks == 0 {
            return None;
        }
        self.expected_position = moving;
        Some(Movement {
            position: moving,
            pending: Some(self),
            landing: None,
        })
    }
}
