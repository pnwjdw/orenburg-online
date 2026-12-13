//! Server capsule motor using Avian's continuous shape sweeps.

use super::{CharacterDefinition, DefinitionError};
use crate::animation::air::{
    ROLL_CONTROL_LOCK_SECONDS, ROLL_MAX_DROP_METERS, ROLL_MIN_DROP_METERS, is_roll_drop,
};
use avian3d::{collider_tree::ColliderTreeSystems, prelude::*};
use bevy_app::App;
use bevy_ecs::prelude::*;
use bevy_math::{Dir3, Quat, Vec3};
use bevy_time::Time;
use oren_shared::{
    GroundSupport, LowLedgePhase, LowLedgeTraversal, MotionChange, PlayerInput, TakeoffCause,
    Validate,
};

mod mesh_step;
mod mesh_support;
mod traversal;
mod water;
pub use traversal::MidRouteContact;

/// A fixed step can leave a support and contact another one; neither event may be lost.
pub const MAX_MOTION_CHANGES_PER_STEP: usize = 2;

/// Accepted intentions copied by the server after sequence and protocol validation.
#[derive(Clone, Copy, Debug, Default, Component)]
pub struct MotorInput {
    /// Continuous intentions; movement is local right/forward.
    pub intent: PlayerInput,
    /// A rising jump edge, including a press/release within one server step.
    pub jump_pressed: bool,
}

/// Owned, read-only physical state for snapshots and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotorState {
    /// Ordered physical changes produced by this fixed step, cleared on the next step.
    pub motion_changes: [Option<MotionChange>; MAX_MOTION_CHANGES_PER_STEP],
    /// World velocity after contacts, in metres per second.
    pub velocity: Vec3,
    /// A walkable supporting surface was found this step.
    pub grounded: bool,
    /// Actual closest walkable plane, without inferring a plane behind an obstruction.
    pub ground_support: Option<GroundSupport>,
    /// Server-local collider for that closest plane; never sent as an ECS entity on the wire.
    pub ground_support_entity: Option<Entity>,
    /// Actual capsule posture, including refused stand-up attempts.
    pub crouched: bool,
    /// Remaining sprint reserve, normalized to [0, 1].
    pub stamina: f32,
    /// Remaining health in [0, 100].
    pub health: f32,
    /// Remaining armour in [0, 100].
    pub armour: f32,
    /// Body heading in radians, independent of camera pitch.
    pub body_yaw: f32,
}

#[derive(Clone, Copy, Debug)]
struct Support {
    entity: Entity,
    position: Vec3,
    rotation: Quat,
    point: Vec3,
}

#[derive(Clone, Copy, Debug)]
struct ReleasedSupport {
    entity: Entity,
    inherit_velocity: bool,
    pre_impact_velocity: Option<Vec3>,
}

/// Server-local measurements of an accepted low-ledge jump.
#[derive(Clone, Copy, Debug)]
pub struct LowLedgeContact {
    /// The actual physical collider hit by the side and top rays.
    pub obstacle: Entity,
    /// Upper edge point in world metres.
    pub edge_point: Vec3,
    /// Outward approach-face normal in world space.
    pub face_normal: Vec3,
    /// Rise from the supporting plane in metres.
    pub height_m: f32,
    /// Current measured phase.
    pub phase: LowLedgePhase,
}

// Keep the confirming contact briefly so a coalesced snapshot can retain it.
const LOW_LEDGE_MOUNTED_SECONDS: f32 = 0.12;
const LOW_LEDGE_SETTLE_SECONDS: f32 = 0.45;
const LOW_LEDGE_SETTLE_MPS: f32 = 1.8;

#[derive(Clone, Copy, Debug)]
struct ActiveLowLedge {
    contact: LowLedgeContact,
    obstacle_position: Vec3,
    obstacle_rotation: Quat,
    half_extents: Vec3,
    settle_remaining: Option<f32>,
    mounted_seconds: f32,
}

impl ActiveLowLedge {
    fn matches_obstacle(self, queries: &MoveAndSlide) -> bool {
        queries.colliders.get(self.contact.obstacle).is_ok_and(
            |(collider, position, rotation, _)| {
                position.0.distance_squared(self.obstacle_position) < 1e-6
                    && rotation.0.dot(self.obstacle_rotation).abs() > 0.999_999
                    && collider.shape_scaled().as_cuboid().is_some_and(|shape| {
                        shape.half_extents.distance_squared(self.half_extents) < 1e-8
                    })
            },
        )
    }

    fn top_contact(self, probe: &GroundProbe) -> Option<ShapeHitData> {
        probe.closest_support().filter(|hit| {
            hit.entity == self.contact.obstacle
                && (hit.point1.y - self.contact.edge_point.y).abs() <= 0.002
        })
    }

    fn inset_delta(self, position: Vec3, inset: f32) -> Option<Vec3> {
        let x = self.half_extents.x - inset;
        let z = self.half_extents.z - inset;
        if x <= 0.0 || z <= 0.0 {
            return None;
        }
        let local = self.obstacle_rotation.inverse() * (position - self.obstacle_position);
        Some(
            self.obstacle_rotation
                * Vec3::new(
                    local.x.clamp(-x, x) - local.x,
                    0.0,
                    local.z.clamp(-z, z) - local.z,
                ),
        )
    }
}

/// Authoritative kinematic capsule; controls never supply a position.
#[derive(Clone, Debug, Component)]
#[require(RigidBody::Kinematic, CustomPositionIntegration, MotorInput)]
pub struct CharacterMotor {
    state: MotorState,
    water: water::Contact,
    fall_peak: f32,
    roll_remaining: f32,
    mesh_step: Option<mesh_step::MeshStep>,
    traversal: Option<traversal::Route>,
    low_ledge: Option<ActiveLowLedge>,
    settled_horizontal_velocity: Option<Vec3>,
    ground_stop_speed: Option<f32>,
    support: Option<Support>,
    released_support: Option<ReleasedSupport>,
    exhausted: bool,
    stamina_enabled: bool,
    airborne: bool,
    map_waiting: bool,
}

impl CharacterMotor {
    /// Turn the body for a weapon action decided by the authoritative aiming
    /// state. Velocity, posture and support are untouched.
    pub fn face_weapon(&mut self, yaw: f32) {
        if yaw.is_finite() && self.state.health > 0.0 && self.roll_remaining == 0.0 {
            self.state.body_yaw = yaw.rem_euclid(std::f32::consts::TAU);
        }
    }

    /// Return a restored capsule to ordinary motion after leaving a vehicle.
    pub fn resume_from_vehicle(&mut self, yaw: f32) {
        self.water = water::Contact::default();
        self.state.body_yaw = yaw;
        self.state.velocity = Vec3::ZERO;
        self.state.grounded = false;
        self.state.ground_support = None;
        self.state.ground_support_entity = None;
        self.state.motion_changes = [None; MAX_MOTION_CHANGES_PER_STEP];
        self.fall_peak = f32::NEG_INFINITY;
        self.roll_remaining = 0.0;
        self.mesh_step = None;
        self.traversal = None;
        self.low_ledge = None;
        self.settled_horizontal_velocity = None;
        self.ground_stop_speed = None;
        self.support = None;
        self.released_support = None;
        self.airborne = false;
    }

    /// Keep the current capsule and support while an authored map destination is prepared.
    pub fn hold_for_map(&mut self, waiting: bool) {
        self.map_waiting = waiting;
        if waiting {
            self.mesh_step = None;
            self.state.velocity = Vec3::ZERO;
            self.state.motion_changes = [None; MAX_MOTION_CHANGES_PER_STEP];
            self.settled_horizontal_velocity = None;
            self.ground_stop_speed = None;
        }
    }

    /// Clear old motion/contact while retaining identity, aim, vitals and stamina.
    pub fn finish_map_relocation(&mut self) {
        self.resume_from_vehicle(self.state.body_yaw);
        self.state.crouched = false;
        self.map_waiting = false;
    }

    /// Construct server-owned vitals; invalid state is rejected before spawning.
    pub fn new(health: f32, armour: f32, yaw: f32) -> Result<Self, DefinitionError> {
        if !health.is_finite()
            || !armour.is_finite()
            || !yaw.is_finite()
            || !(0.0..=100.0).contains(&health)
            || !(0.0..=100.0).contains(&armour)
        {
            return Err(DefinitionError::Invalid("initial vitals"));
        }
        Ok(Self {
            water: water::Contact::default(),
            state: MotorState {
                motion_changes: [None; MAX_MOTION_CHANGES_PER_STEP],
                velocity: Vec3::ZERO,
                grounded: false,
                ground_support: None,
                ground_support_entity: None,
                crouched: false,
                stamina: 1.0,
                health,
                armour,
                body_yaw: yaw,
            },
            fall_peak: f32::NEG_INFINITY,
            roll_remaining: 0.0,
            mesh_step: None,
            traversal: None,
            low_ledge: None,
            settled_horizontal_velocity: None,
            ground_stop_speed: None,
            support: None,
            released_support: None,
            exhausted: false,
            stamina_enabled: true,
            airborne: false,
            map_waiting: false,
        })
    }

    /// Whether a real heavy landing still locks the authoritative roll.
    pub fn roll_locked(&self) -> bool {
        self.roll_remaining > 0.0
    }

    /// Copy physical results without exposing mutable authoritative state.
    pub fn state(&self) -> MotorState {
        self.state
    }

    /// The last verified contact in the frame of its physical collider.
    pub fn local_ground_contact(&self) -> Option<(Entity, Vec3)> {
        let support = self.support?;
        let plane = self.state.ground_support?;
        (self.state.ground_support_entity == Some(support.entity)).then(|| {
            let local =
                support.rotation.inverse() * (Vec3::from_array(plane.point) - support.position);
            (support.entity, local)
        })
    }

    /// Set whether a verified vehicle surface carries the capsule with it.
    /// The surface remains solid, and the last contact velocity is inherited on release.
    pub fn set_vehicle_support_released(&mut self, entity: Entity, released: bool) {
        if !self.support.is_some_and(|support| support.entity == entity) {
            return;
        }
        match self.released_support {
            None if released => {
                self.released_support = Some(ReleasedSupport {
                    entity,
                    inherit_velocity: true,
                    pre_impact_velocity: None,
                });
            }
            Some(previous)
                if !released
                    && previous.entity == entity
                    && previous.pre_impact_velocity.is_none() =>
            {
                self.released_support = None;
            }
            _ => {}
        }
    }

    /// Stop following a cargo floor while carrying its velocity from before the hit.
    /// A loss of balance remains active until contact with the same collider ends.
    pub fn release_cargo_floor(&mut self, entity: Entity, pre_impact_velocity: Vec3) {
        if self.released_support.is_none()
            && self.support.is_some_and(|support| support.entity == entity)
            && pre_impact_velocity.is_finite()
        {
            self.released_support = Some(ReleasedSupport {
                entity,
                inherit_velocity: true,
                pre_impact_velocity: Some(pre_impact_velocity),
            });
        }
    }

    /// Observed horizontal motion during an assisted step and the physical vertical speed.
    pub fn snapshot_velocity(&self) -> Vec3 {
        self.settled_horizontal_velocity
            .map_or(self.state.velocity, |step| {
                step.with_y(self.state.velocity.y)
            })
    }

    /// Copy the provenance of the current accepted thin or broad capsule path.
    pub fn mid_route(&self) -> Option<MidRouteContact> {
        if self.map_waiting || self.state.grounded || self.state.health <= 0.0 {
            return None;
        }
        self.traversal.as_ref()?.contact
    }

    /// Copy the current low ledge contact for the authoritative snapshot publisher.
    pub fn low_ledge(&self) -> Option<LowLedgeContact> {
        // A true physical rim landing can precede the flat-top confirmation.
        // A grounded pending contact must not masquerade as airborne in a snapshot.
        self.low_ledge
            .filter(|ledge| !self.state.grounded || ledge.contact.phase == LowLedgePhase::Mounted)
            .map(|ledge| ledge.contact)
    }

    /// Apply a gameplay preference without changing speed or granting movement authority.
    pub fn set_stamina_enabled(&mut self, enabled: bool) {
        self.stamina_enabled = enabled;
        if !enabled {
            self.state.stamina = 1.0;
            self.exhausted = false;
        }
    }

    /// Edit server-owned vitals without rebuilding the moving capsule or changing its contacts.
    pub fn set_vitals(&mut self, health: f32, armour: f32) -> Result<(), DefinitionError> {
        if !(0.0..=100.0).contains(&health) || !(0.0..=100.0).contains(&armour) {
            return Err(DefinitionError::Invalid("vitals"));
        }
        self.state.health = health;
        self.state.armour = armour;
        Ok(())
    }

    /// Restore the persistent state of an already relocated capsule. A bad
    /// field must leave all four values intact. Loading releases held input,
    /// including the sprint lock from a previous exhaustion cycle.
    pub fn restore_vitals_and_facing(
        &mut self,
        health: f32,
        armour: f32,
        stamina: f32,
        yaw: f32,
    ) -> Result<(), DefinitionError> {
        use std::f32::consts::TAU;
        if !(0.0..=1.0).contains(&stamina) || !(-TAU..=TAU).contains(&yaw) {
            return Err(DefinitionError::Invalid("saved stamina or heading"));
        }
        self.set_vitals(health, armour)?;
        self.state.stamina = if self.stamina_enabled { stamina } else { 1.0 };
        self.exhausted = self.state.stamina == 0.0;
        self.state.body_yaw = yaw.rem_euclid(TAU);
        Ok(())
    }

    /// Apply server-validated damage; falls bypass armour, ballistic hits may consume it.
    pub fn damage(&mut self, amount: f32, armour_absorbs: bool) -> Result<(), DefinitionError> {
        if !amount.is_finite() || amount < 0.0 {
            return Err(DefinitionError::Invalid("damage"));
        }
        let absorbed = if armour_absorbs {
            amount.min(self.state.armour)
        } else {
            0.0
        };
        self.state.armour -= absorbed;
        self.state.health = (self.state.health - (amount - absorbed)).max(0.0);
        Ok(())
    }
}

/// A physical obstacle that cannot be used to start or continue an assisted climb.
#[derive(Component)]
pub struct TraversalBarrier;

/// Runs after collider-tree preparation and before collision-pair collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct CharacterMotorStep;

pub(super) fn install(app: &mut App) {
    app.configure_sets(
        PhysicsSchedule,
        CharacterMotorStep
            .after(ColliderTreeSystems::UpdateAabbs)
            .before(BroadPhaseSystems::CollectCollisions),
    )
    .add_systems(PhysicsSchedule, move_characters.in_set(CharacterMotorStep));
}

type Characters<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut CharacterMotor,
        &'static mut MotorInput,
        &'static mut Position,
        &'static mut Collider,
        &'static mut LinearVelocity,
    ),
>;

#[derive(Clone)]
struct Work {
    entity: Entity,
    motor: CharacterMotor,
    input: MotorInput,
    position: Vec3,
    collider: Collider,
    collider_changed: bool,
}

fn move_characters(
    definition: Res<CharacterDefinition>,
    time: Res<Time>,
    mut params: ParamSet<(MoveAndSlide, Characters)>,
    barriers: Query<(), With<TraversalBarrier>>,
    mut work: Local<Vec<Work>>,
) {
    work.clear();
    for (entity, motor, mut input, position, collider, mut velocity) in &mut params.p1() {
        if motor.map_waiting {
            input.jump_pressed = false;
            velocity.0 = Vec3::ZERO;
            continue;
        }
        work.push(Work {
            entity,
            motor: motor.clone(),
            input: *input,
            position: position.0,
            collider: collider.clone(),
            collider_changed: false,
        });
    }
    let queries = params.p0();
    for actor in work.iter_mut() {
        advance(actor, &definition, &queries, time.delta_secs(), &|entity| {
            barriers.contains(entity)
        });
    }
    let mut characters = params.p1();
    for actor in work.iter() {
        if let Ok((_, mut motor, mut input, mut position, mut collider, mut velocity)) =
            characters.get_mut(actor.entity)
        {
            *motor = actor.motor.clone();
            input.jump_pressed = false;
            position.0 = actor.position;
            if actor.collider_changed {
                *collider = actor.collider.clone();
            }
            velocity.0 = motor.state.velocity;
        }
    }
}

#[derive(Default)]
struct GroundProbe {
    closest: Option<ShapeHitData>,
    closest_is_walkable: bool,
    walkable: Option<ShapeHitData>,
}

impl GroundProbe {
    fn consider(&mut self, hit: ShapeHitData, walkable: bool) {
        if self
            .closest
            .is_none_or(|other| hit.distance < other.distance)
        {
            self.closest = Some(hit);
            self.closest_is_walkable = walkable;
        }
        if walkable
            && self
                .walkable
                .is_none_or(|other| hit.distance < other.distance)
        {
            self.walkable = Some(hit);
        }
    }

    fn closest_support(&self) -> Option<ShapeHitData> {
        self.closest.filter(|_| self.closest_is_walkable)
    }

    fn support_plane(&self) -> Option<(GroundSupport, Entity)> {
        let hit = self.closest_support()?;
        let support = GroundSupport {
            surface: None,
            point: hit.point1.to_array(),
            normal: hit.normal1.try_normalize()?.to_array(),
        };
        support.validate().ok()?;
        Some((support, hit.entity))
    }
}

fn cast_down(
    queries: &MoveAndSlide,
    shape: &Collider,
    position: Vec3,
    distance: f32,
    filter: &SpatialQueryFilter,
    min_up: f32,
    is_blocked: &impl Fn(Entity) -> bool,
) -> GroundProbe {
    probe_ground::<true>(
        queries, shape, position, distance, filter, min_up, is_blocked,
    )
}

fn probe_ground<const CONTACT_FALLBACK: bool>(
    queries: &MoveAndSlide,
    shape: &Collider,
    position: Vec3,
    distance: f32,
    filter: &SpatialQueryFilter,
    min_up: f32,
    is_blocked: &impl Fn(Entity) -> bool,
) -> GroundProbe {
    // Ground support is the lower hemisphere. Casting the entire long capsule
    // against a large convex floor produces degenerate parallel support points.
    let Some(capsule) = shape.shape().as_capsule() else {
        return GroundProbe::default();
    };
    let position = position - Vec3::Y * capsule.half_height();
    let hemisphere = Collider::sphere(capsule.radius);
    let shape = &hemisphere;
    let sole_y = position.y - capsule.radius;
    let mut probe = GroundProbe::default();
    let mut consider = |hit: ShapeHitData| {
        // A rounded edge can return a walkable normal even when the sole is below it.
        // Retain the obstruction and decline the foothold in that case.
        let walkable =
            hit.normal1.y >= min_up && (!is_blocked(hit.entity) || hit.point1.y <= sole_y);
        probe.consider(hit, walkable);
    };
    // A steep convex edge may be closer than the walkable floor beside it.
    // Keep both the first obstruction and the nearest valid support instead
    // of rejecting all support after filtering only the closest cast result.
    queries.spatial_query.shape_hits_callback(
        shape,
        position,
        Quat::IDENTITY,
        Dir3::NEG_Y,
        &ShapeCastConfig {
            ignore_origin_penetration: true,
            ..ShapeCastConfig::from_max_distance(distance)
        },
        filter,
        |hit| {
            if queries.colliders.contains(hit.entity) {
                consider(hit);
            }
            true
        },
    );
    if !CONTACT_FALLBACK {
        return probe;
    }
    // Short support probes also use the narrow-phase contact query. This remains
    // stable for large, thin convex floors where GJK shape casts can miss a hit.
    for entity in queries
        .spatial_query
        .aabb_intersections_with_aabb(shape.aabb(position, Quat::IDENTITY, distance))
    {
        let Ok((other, other_position, rotation, layers)) = queries.colliders.get(entity) else {
            continue;
        };
        if !filter.test(entity, layers.copied().unwrap_or_default()) {
            continue;
        }
        let Ok(Some(contact)) = avian3d::collision::collider::contact_query::contact(
            other,
            other_position.0,
            *rotation,
            shape,
            position,
            Quat::IDENTITY,
            distance,
        ) else {
            continue;
        };
        if let Some(hit) = contact_probe_hit(entity, rotation.0, &contact, distance) {
            consider(hit);
        }
    }
    // Avian's mesh-level cast and nearest contact each return one contact
    // per collider. A steep triangle edge may mask an adjacent walkable
    // face in the same mesh. Retest only that collider and keep the original
    // obstruction as the limit for any downward snap.
    if probe.walkable.is_none()
        && let Some(first) = probe.closest
        && first.normal1.y > 0.0
        && !is_blocked(first.entity)
        && let Ok((other, other_position, rotation, _)) = queries.colliders.get(first.entity)
        && let Some(mesh) = other.shape_scaled().as_trimesh()
        && let Some(hit) = mesh_support::beside_edge(
            mesh,
            (other_position.0, rotation.0),
            (position, capsule.radius),
            first,
            min_up,
            distance,
        )
    {
        probe.consider(hit, true);
    }
    probe
}

fn contact_probe_hit(
    entity: Entity,
    rotation: Quat,
    contact: &avian3d::collision::contact_types::SingleContact,
    distance: f32,
) -> Option<ShapeHitData> {
    let normal = rotation * contact.local_normal1;
    if normal.y <= 0.001 {
        return None;
    }
    let separation = (-contact.penetration / normal.y).max(0.0);
    if separation > distance {
        return None;
    }
    Some(ShapeHitData {
        entity,
        distance: separation,
        normal1: normal,
        normal2: -normal,
        // Avian 0.8 contact_query rotates Parry's world-space points without
        // subtracting either collider's translation. Undo only that rotation;
        // adding the collider position again would move the supporting plane.
        point1: rotation * contact.local_point1,
        point2: contact.local_point2,
    })
}

fn sweep(
    queries: &MoveAndSlide,
    shape: &Collider,
    position: Vec3,
    displacement: Vec3,
    filter: &SpatialQueryFilter,
    skin: f32,
) -> bool {
    let Ok((direction, distance)) = Dir3::new_and_length(displacement) else {
        return true;
    };
    queries
        .spatial_query
        .cast_shape_predicate(
            shape,
            position,
            Quat::IDENTITY,
            direction,
            &ShapeCastConfig {
                max_distance: distance,
                target_distance: skin,
                ignore_origin_penetration: true,
                ..Default::default()
            },
            filter,
            &|entity| queries.colliders.contains(entity),
        )
        .is_none_or(|hit| hit.distance >= distance - 0.0001)
}

fn jump_onto_ledge(
    queries: &MoveAndSlide,
    actor: &Work,
    def: &CharacterDefinition,
    filter: &SpatialQueryFilter,
    (start, foot_y, ground_point): (Vec3, f32, Option<Vec3>),
    direction: Vec3,
    is_blocked: &impl Fn(Entity) -> bool,
) -> Option<(f32, Option<ActiveLowLedge>)> {
    const MAX_LEDGE: f32 = 1.5;
    const MAX_RUNNING_REACH: f32 = 1.30;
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
    // Use the distance already reachable by the apex of an ordinary jump.
    let lead_seconds = (2.0 * def.jump_height / def.gravity).sqrt();
    let approach_speed = actor.motor.state.velocity.dot(*forward);
    let running_reach = (approach_speed.max(0.0) * lead_seconds).min(MAX_RUNNING_REACH);
    let wall_origin = start.with_y(foot_y + def.step_height);
    let wall = ray(wall_origin, forward, def.radius + 0.45 + running_reach)?;
    if is_blocked(wall.entity) || wall.normal.dot(*forward) > -0.5 || wall.normal.y.abs() > 0.45 {
        return None;
    }
    let across = *forward * (wall.distance + def.radius + 4.0 * def.skin_width);
    let top_origin = (start + across).with_y(foot_y + MAX_LEDGE + 4.0 * def.skin_width);
    let top = ray(top_origin, Dir3::NEG_Y, MAX_LEDGE)?;
    let height = top_origin.y - top.distance - foot_y;
    if top.entity != wall.entity
        || top.distance <= def.skin_width
        || top.normal.y < def.max_slope_degrees.to_radians().cos()
        || !(def.step_height..=MAX_LEDGE).contains(&height)
    {
        return None;
    }
    let lift = Vec3::Y * (height + 0.12).max(def.jump_height);
    let clear = sweep(
        queries,
        &actor.collider,
        start,
        lift,
        filter,
        def.skin_width,
    ) && sweep(
        queries,
        &actor.collider,
        start + lift,
        across,
        filter,
        def.skin_width,
    );
    if !clear {
        return None;
    }
    let low_ledge = ground_point.and_then(|ground_point| {
        capture_low_ledge(
            queries,
            wall.entity,
            wall_origin + *forward * wall.distance,
            wall.normal,
            top_origin.y - top.distance,
            ground_point,
        )
    });
    Some((lift.y, low_ledge))
}

fn capture_low_ledge(
    queries: &MoveAndSlide,
    obstacle: Entity,
    wall_point: Vec3,
    face_normal: Vec3,
    measured_top_y: f32,
    ground_point: Vec3,
) -> Option<ActiveLowLedge> {
    let (collider, position, rotation, _) = queries.colliders.get(obstacle).ok()?;
    let up = rotation.0 * Vec3::Y;
    if up.y <= 0.0 || up.x.abs().max(up.z.abs()) > 0.0001 || face_normal.y.abs() > 0.0001 {
        return None;
    }
    let half_extents = collider.shape_scaled().as_cuboid()?.half_extents;
    let local_wall = rotation.0.inverse() * (wall_point - position.0);
    let edge_point = position.0 + rotation.0 * local_wall.with_y(half_extents.y);
    let height_m = edge_point.y - ground_point.y;
    if (edge_point.y - measured_top_y).abs() > 0.001
        || !LowLedgeTraversal::contains_height(height_m)
    {
        return None;
    }
    Some(ActiveLowLedge {
        contact: LowLedgeContact {
            obstacle,
            edge_point,
            face_normal,
            height_m,
            phase: LowLedgePhase::Rising,
        },
        obstacle_position: position.0,
        obstacle_rotation: rotation.0,
        half_extents,
        settle_remaining: None,
        mounted_seconds: LOW_LEDGE_MOUNTED_SECONDS,
    })
}

fn settle_low_ledge(
    queries: &MoveAndSlide,
    shape: &Collider,
    def: &CharacterDefinition,
    filter: &SpatialQueryFilter,
    ledge: ActiveLowLedge,
    (start, position, height): (Vec3, Vec3, f32),
    dt: f32,
) -> Option<Vec3> {
    // Inertia already spent part of this tick's walking distance.
    let travelled = (position - start).with_y(0.0).length();
    let budget = (def.walk_speed.min(LOW_LEDGE_SETTLE_MPS) * dt - travelled).max(0.0);
    let forward = ledge
        .inset_delta(position, def.radius + def.skin_width)?
        .clamp_length_max(budget);
    if forward.length_squared() < 1e-8 {
        return None;
    }
    let clear = position.with_y(
        position
            .y
            .max(ledge.contact.edge_point.y + height * 0.5 + def.skin_width),
    );
    if !sweep(
        queries,
        shape,
        position,
        clear - position,
        filter,
        def.skin_width,
    ) {
        return None;
    }
    // The upright box is entirely below the lifted capsule. Only exclude
    // this verified support from its coplanar sweep, never any other collider.
    let mut top_filter = filter.clone();
    top_filter.excluded_entities.insert(ledge.contact.obstacle);
    sweep(queries, shape, clear, forward, &top_filter, def.skin_width).then_some(clear + forward)
}

fn resize_capsule(
    actor: &mut Work,
    def: &CharacterDefinition,
    queries: &MoveAndSlide,
    filter: &SpatialQueryFilter,
    position: &mut Vec3,
    wants_crouch: bool,
) -> f32 {
    let Some(old) = actor.collider.shape().as_capsule() else {
        return def.height;
    };
    let old_height = 2.0 * (old.half_height() + old.radius);
    let crouched = wants_crouch && actor.motor.state.health > 0.0;
    let desired_height = if crouched {
        def.crouch_height
    } else {
        def.height
    };
    if (old_height - desired_height).abs() < 0.00001 && (old.radius - def.radius).abs() < 0.00001 {
        actor.motor.state.crouched = crouched;
        return old_height;
    }
    let Ok(collider) = def.capsule(crouched) else {
        return old_height;
    };
    let candidate = *position + Vec3::Y * (desired_height - old_height) * 0.5;
    let shrinks = desired_height <= old_height && def.radius <= old.radius;
    let same_radius = (old.radius - def.radius).abs() < 0.00001;
    let blocked = if shrinks {
        false
    } else if same_radius {
        // Only the upper hemisphere sweeps into new volume when a capsule grows.
        // The existing cylinder and lower hemisphere must not reject tangent walls.
        let top = *position + Vec3::Y * old.half_height();
        let hemisphere = Collider::sphere(old.radius);
        !sweep(
            queries,
            &hemisphere,
            top,
            Vec3::Y * (desired_height - old_height),
            filter,
            0.0,
        )
    } else {
        queries
            .spatial_query
            .shape_intersections(&collider, candidate, Quat::IDENTITY, filter)
            .into_iter()
            .any(|entity| queries.colliders.contains(entity))
    };
    if blocked {
        return old_height;
    }
    *position = candidate;
    actor.collider = collider;
    actor.collider_changed = true;
    actor.motor.state.crouched = crouched;
    desired_height
}

fn advance(
    actor: &mut Work,
    def: &CharacterDefinition,
    queries: &MoveAndSlide,
    dt: f32,
    is_blocked: &impl Fn(Entity) -> bool,
) {
    actor.motor.state.motion_changes = [None; MAX_MOTION_CHANGES_PER_STEP];
    actor.motor.settled_horizontal_velocity = None;
    actor.motor.state.ground_support = None;
    actor.motor.state.ground_support_entity = None;
    if dt <= 0.0 || actor.input.intent.validate().is_err() {
        return;
    }
    let filter = SpatialQueryFilter::from_excluded_entities([actor.entity]);
    if water::advance(actor, def, queries, &filter, dt) {
        return;
    }
    if let Some(route) = actor.motor.traversal.take()
        && route.step(actor, queries, def, &filter, dt, is_blocked)
    {
        return;
    }
    let min_up = def.max_slope_degrees.to_radians().cos();
    let config = MoveAndSlideConfig {
        skin_width: def.skin_width,
        ..Default::default()
    };
    let mut position = actor.position;
    let mut support_velocity = Vec3::ZERO;
    let mut released = actor.motor.released_support;
    if let Some(support) = actor.motor.support.take()
        && let Ok((_, current, rotation, _)) = queries.colliders.get(support.entity)
    {
        let point = current.0
            + rotation.0 * (support.rotation.inverse() * (support.point - support.position));
        let delta = point - support.point;
        support_velocity = delta / dt;
        if let Some(release) = released
            .as_mut()
            .filter(|release| release.entity == support.entity)
        {
            if release.inherit_velocity {
                actor.motor.state.velocity +=
                    release.pre_impact_velocity.unwrap_or(support_velocity);
                release.inherit_velocity = false;
            }
            support_velocity = Vec3::ZERO;
        } else {
            let carry_filter =
                SpatialQueryFilter::from_excluded_entities([actor.entity, support.entity]);
            let moved = queries.move_and_slide(
                &actor.collider,
                position,
                Quat::IDENTITY,
                support_velocity,
                std::time::Duration::from_secs_f32(dt),
                &config,
                &carry_filter,
                |_| MoveAndSlideHitResponse::Accept,
            );
            position = moved.position;
        }
    }

    let rolling = actor.motor.roll_locked();
    let slipping = released.is_some();
    actor.motor.roll_remaining = (actor.motor.roll_remaining - dt).max(0.0);
    let input = if rolling || slipping {
        PlayerInput {
            crouch: actor.motor.state.crouched,
            ..Default::default()
        }
    } else {
        actor.input.intent
    };
    let height = resize_capsule(actor, def, queries, &filter, &mut position, input.crouch);
    let foot_y = position.y - height * 0.5;
    let ground_probe = cast_down(
        queries,
        &actor.collider,
        position,
        def.skin_width * 4.0 + 0.01,
        &filter,
        min_up,
        is_blocked,
    );
    let ground = ground_probe.walkable;
    let ground_plane = ground_probe.closest_support();
    let was_grounded = actor.motor.state.grounded;
    let pending_mesh_step = actor.motor.mesh_step.take();
    // An interrupted mechanical step must not inherit an artificial launch.
    if pending_mesh_step.is_some() {
        actor.motor.state.velocity.y = 0.0;
    }
    let incoming_vertical = actor.motor.state.velocity.y;
    // Walking uphill has positive world Y velocity while remaining supported.
    // An airborne capsule may attach only while descending or nearly stationary.
    let grounded = ground.is_some() && (was_grounded || incoming_vertical <= 0.1);
    let alive = actor.motor.state.health > 0.0;
    if !alive
        || actor.motor.state.crouched
        || actor.motor.low_ledge.is_some_and(|ledge| {
            is_blocked(ledge.contact.obstacle) || !ledge.matches_obstacle(queries)
        })
    {
        actor.motor.low_ledge = None;
    }
    let direction = if alive {
        Quat::from_rotation_y(input.view_yaw)
            * Vec3::new(input.movement[0], 0.0, -input.movement[1])
    } else {
        Vec3::ZERO
    };
    let moving = direction.length_squared() > 0.0;
    if actor
        .motor
        .low_ledge
        .is_some_and(|ledge| direction.dot(ledge.contact.face_normal) > 0.001)
    {
        actor.motor.low_ledge = None;
    }
    if !input.sprint {
        actor.motor.exhausted = false;
    }
    // Aiming keeps the body on the camera and strafes; otherwise the body
    // turns to run where it goes, so every direction is a forward run.
    let sprint_requested = input.sprint
        && (input.movement[1] > 0.25 || !input.aim)
        && !input.walk
        && !actor.motor.state.crouched
        && moving
        && (!actor.motor.stamina_enabled
            || (!actor.motor.exhausted && actor.motor.state.stamina > 0.0));
    let sprint = sprint_requested && grounded;
    if actor.motor.stamina_enabled {
        actor.motor.state.stamina = (actor.motor.state.stamina
            + if sprint {
                -dt / def.sprint_seconds
            } else {
                dt / def.stamina_recovery_seconds
            })
        .clamp(0.0, 1.0);
        if actor.motor.state.stamina <= 0.0 {
            actor.motor.exhausted = true;
        }
    }
    let mut speed = if actor.motor.state.crouched {
        def.crouch_speed
    } else if input.walk {
        def.walk_speed
    } else if sprint {
        def.sprint_speed
    } else {
        def.run_speed
    };
    if !actor.motor.state.crouched && !input.walk && input.aim {
        speed = directional_speed(def, input.movement, speed);
    }
    let mesh_step_input = alive
        && moving
        && !actor.input.jump_pressed
        && !actor.motor.state.crouched
        && !rolling
        && !slipping;
    let retained_mesh_step =
        pending_mesh_step.filter(|step| mesh_step_input && step.follows(direction));
    if pending_mesh_step.is_some() && retained_mesh_step.is_none() {
        actor.motor.state.velocity = Vec3::ZERO;
    }
    let mut horizontal = actor.motor.state.velocity * Vec3::new(1.0, 0.0, 1.0);
    let target = direction * speed;
    let stop_speed = if !moving
        && grounded
        && was_grounded
        && alive
        && !rolling
        && !slipping
        && !actor.input.jump_pressed
    {
        // Keep the release speed for the whole stop so a sprint brakes
        // linearly. Maintain normal running deceleration at lower speeds.
        *actor
            .motor
            .ground_stop_speed
            .get_or_insert_with(|| horizontal.length().clamp(def.run_speed, def.sprint_speed))
    } else {
        actor.motor.ground_stop_speed = None;
        def.run_speed
    };
    let accel = if moving {
        def.run_speed / def.acceleration_seconds
    } else {
        stop_speed / def.stopping_seconds
    };
    let steering = if grounded && !input.aim && !input.walk {
        let travel = horizontal.normalize_or_zero();
        let reversal = (-direction.dot(travel)).max(0.0);
        let cornering =
            if !actor.motor.state.crouched && travel != Vec3::ZERO && target != Vec3::ZERO {
                // A held-forward diagonal reversal is perpendicular, so a negative heading
                // dot alone misses the old lateral speed. Boost wide turns while transverse
                // velocity exceeds forward velocity, within the existing reversal limit.
                let alignment = direction.normalize_or_zero().dot(travel);
                (1.0 - alignment * std::f32::consts::SQRT_2).clamp(0.0, 1.0)
            } else {
                0.0
            };
        1.0 + 1.75 * reversal.max(cornering)
    } else if grounded {
        1.0
    } else {
        def.air_control
    };
    let change = (target - horizontal).clamp_length_max(accel * dt * steering);
    horizontal += change;
    // The previous completed physics step must have confirmed contact. A short
    // airborne jump under a low roof can still lie inside the ground probe; an
    // input there must not skip the pending landing and reset its flight identity.
    let jump = actor.input.jump_pressed
        && was_grounded
        && grounded
        && alive
        && !rolling
        && !slipping
        && !actor.motor.state.crouched;
    let mut vertical = actor.motor.state.velocity.y;
    // A nearby floor preserves contact at a convex seam, but it is not the
    // actual motion plane while a closer steep edge holds the capsule above
    // it. Keep that edge's projected vertical motion instead of pinning Y to
    // the farther floor and preventing the complete step path from advancing.
    if grounded && ground_plane.is_some() {
        vertical = 0.0;
    }
    if jump {
        actor.motor.low_ledge = None;
        if let Some(route) = traversal::Route::plan(
            queries,
            actor,
            def,
            &filter,
            (position, foot_y),
            direction,
            is_blocked,
        ) {
            actor.position = position;
            if route.step(actor, queries, def, &filter, dt, is_blocked) {
                actor.motor.airborne = true;
                actor.motor.state.motion_changes[0] = Some(MotionChange::Takeoff {
                    cause: TakeoffCause::Jump,
                });
                return;
            }
        }
        let rise = if let Some((rise, low_ledge)) = jump_onto_ledge(
            queries,
            actor,
            def,
            &filter,
            (position, foot_y, ground_plane.map(|hit| hit.point1)),
            direction,
            is_blocked,
        ) {
            horizontal = direction.normalize_or_zero() * horizontal.length().max(1.8);
            actor.motor.low_ledge = low_ledge;
            rise
        } else {
            def.jump_height
        };
        vertical = (2.0 * def.gravity * rise).sqrt() + support_velocity.y;
        horizontal += support_velocity * Vec3::new(1.0, 0.0, 1.0);
    }
    let mut velocity = horizontal + Vec3::Y * (vertical - def.gravity * dt);
    if grounded
        && !jump
        && let Some(hit) = &ground_plane
    {
        // Tangent velocity preserves the requested horizontal speed on a walkable ramp.
        velocity.y = -(horizontal.x * hit.normal1.x + horizontal.z * hit.normal1.z) / hit.normal1.y;
    }
    let start = position;
    let mut steep_contact = None;
    let mut step_obstacle = None;
    let mut contact_impact: Option<f32> = None;
    let low_ledge_obstacle = actor.motor.low_ledge.map(|ledge| ledge.contact.obstacle);
    let mut interrupted_low_ledge = false;
    let descending_speed = (-velocity.y).max(-incoming_vertical).max(0.0);
    let mut motion_filter = filter.clone();
    if velocity.y >= 0.0
        && let Some(hit) = &ground
        && let Ok((support_shape, support_position, rotation, _)) =
            queries.colliders.get(hit.entity)
        && support_shape.aabb(support_position.0, *rotation, 0.0).max.y <= foot_y
    {
        // A collider entirely below the capsule's lowest point cannot intersect
        // this non-descending sweep. Avoid degenerate tangent GJK hits on flat floors.
        // Taller/compound support geometry remains in the continuous query.
        motion_filter.excluded_entities.insert(hit.entity);
    }
    let moved = queries.move_and_slide(
        &actor.collider,
        position,
        Quat::IDENTITY,
        velocity,
        std::time::Duration::from_secs_f32(dt),
        &config,
        &motion_filter,
        |hit| {
            if low_ledge_obstacle.is_some_and(|obstacle| obstacle != hit.entity)
                && hit.velocity.dot(**hit.normal) < -0.25
            {
                interrupted_low_ledge = true;
            }
            if hit.normal.y > 0.0
                && hit.position.y - height * 0.5 < hit.point.y
                && is_blocked(hit.entity)
                && let Ok(wall) = Dir3::new(Vec3::new(hit.normal.x, 0.0, hit.normal.z))
            {
                // Let the actual contact slide down and away without inward drive lifting the capsule.
                let inward = hit.velocity.dot(*wall).min(0.0);
                *hit.velocity -= *wall * inward;
            }
            if hit.normal.y >= min_up {
                let impact = (-hit.velocity.y).max(0.0);
                contact_impact = Some(contact_impact.unwrap_or(0.0).max(impact));
            }
            if hit.normal.y.abs() < min_up && horizontal.dot(**hit.normal) < -0.001 {
                step_obstacle = Some(hit.entity);
            }
            if hit.normal.y > 0.001 && hit.normal.y < min_up {
                steep_contact = Some(**hit.normal);
                // Do not convert horizontal input into upward motion on an unwalkable slope.
                if hit.velocity.y > vertical.max(0.0) {
                    hit.velocity.y = vertical.max(0.0);
                }
            }
            MoveAndSlideHitResponse::Accept
        },
    );
    position = moved.position;
    velocity = moved.projected_velocity;

    // A step is accepted only if the complete up/forward/down capsule path is clear.
    let desired = horizontal * dt;
    let progress = (position - start) * Vec3::new(1.0, 0.0, 1.0);
    let mesh_crossing = if mesh_step_input
        && let Some(obstacle) = retained_mesh_step
            .map(|step| step.obstacle())
            .or(step_obstacle)
    {
        let context = mesh_step::Context {
            queries,
            capsule: &actor.collider,
            definition: def,
            filter: &filter,
            blocked: is_blocked,
            height,
            min_up,
        };
        // A short pending step can temporarily lose its floor query. Preserve
        // the held sprint budget during those swept ticks.
        let step_cap = if sprint_requested && !sprint && retained_mesh_step.is_some() {
            let speed = if input.aim {
                directional_speed(def, input.movement, def.sprint_speed)
            } else {
                def.sprint_speed
            };
            speed * direction.length()
        } else {
            target.length()
        };
        // Keep the existing walking budget when starting close to the riser,
        // and preserve established running pace up to the held gait limit.
        let step_speed = horizontal.length().max(def.walk_speed).min(step_cap);
        let step_motion = direction.normalize_or_zero() * step_speed;
        let plan = retained_mesh_step.or_else(|| {
            if !grounded || progress.dot(desired.normalize_or_zero()) >= desired.length() * 0.8 {
                return None;
            }
            mesh_step::MeshStep::plan(&context, start, ground_plane?, obstacle, step_motion, dt)
        });
        plan.and_then(|plan| plan.advance(&context, start, step_motion, dt))
    } else {
        None
    };
    let mesh_moved = mesh_crossing.is_some();
    let mesh_landing = mesh_crossing.and_then(|crossing| {
        position = crossing.position;
        velocity = (position - start) / dt;
        steep_contact = None;
        contact_impact = None;
        actor.motor.mesh_step = crossing.pending;
        crossing.landing
    });
    if !mesh_moved
        && grounded
        && !jump
        && desired.length_squared() > 0.000001
        && progress.dot(desired.normalize()) < desired.length() * 0.8
    {
        let lift = Vec3::Y * (def.step_height + def.skin_width);
        let lift_clear = sweep(
            queries,
            &actor.collider,
            start,
            lift,
            &filter,
            def.skin_width,
        );
        let level_obstacle = step_obstacle.filter(|&entity| {
            queries
                .colliders
                .get(entity)
                .is_ok_and(|(collider, _, rotation, _)| {
                    collider.shape_scaled().as_cuboid().is_some()
                        && (rotation.0 * Vec3::Y).y >= 0.999_999
                })
        });
        let cast_step = |travel| {
            if !sweep(
                queries,
                &actor.collider,
                start + lift,
                travel,
                &filter,
                def.skin_width,
            ) {
                return None;
            }
            let high = start + lift + travel;
            let search = def.step_height + def.skin_width * 2.0;
            let probe = if level_obstacle.is_some() {
                probe_ground::<false>(
                    queries,
                    &actor.collider,
                    high,
                    search,
                    &filter,
                    min_up,
                    is_blocked,
                )
            } else {
                cast_down(
                    queries,
                    &actor.collider,
                    high,
                    search,
                    &filter,
                    min_up,
                    is_blocked,
                )
            };
            let hit = probe.closest_support()?;
            let candidate = high - Vec3::Y * (hit.distance - def.skin_width).max(0.0);
            let mesh_support = queries
                .colliders
                .get(hit.entity)
                .is_ok_and(|(collider, _, _, _)| collider.shape_scaled().as_trimesh().is_some());
            let allowed_rise = if level_obstacle.is_some() || mesh_support {
                // A rounded capsule contact can be below the tread. Apply
                // the step limit to the geometry's actual support point.
                let support_height = ground.map_or(foot_y - def.skin_width, |hit| hit.point1.y);
                hit.point1.y - support_height <= def.step_height + 0.0001
            } else {
                candidate.y - start.y <= search
            };
            ((!is_blocked(hit.entity) || hit.point1.y <= foot_y) && allowed_rise)
                .then_some((candidate, hit))
        };
        let ordinary = lift_clear.then(|| cast_step(desired)).flatten();
        let corner = || {
            let obstacle = level_obstacle?;
            let floor = ground_plane?;
            // At exactly the existing skin margin a vertical sweep beside
            // a riser can report a zero-distance tangent hit. The smaller
            // positive clearance still sweeps the entire capsule overhead.
            if !lift_clear
                && !sweep(
                    queries,
                    &actor.collider,
                    start,
                    lift,
                    &filter,
                    def.skin_width * 0.5,
                )
            {
                return None;
            }
            // A capsule against the vertical face must move far enough that
            // its rounded lower end meets the tread at a walkable normal.
            // Keep the correction within one sprint tick and sweep the entire path.
            let width = def.radius * (1.0 - (1.0 - min_up * min_up).sqrt()) + 2.0 * def.skin_width;
            let reach = width.min(def.sprint_speed * dt);
            if reach <= desired.length() {
                return None;
            }
            let (stepped, hit) = cast_step(desired.normalize() * reach)?;
            let rise = hit.point1.y - floor.point1.y;
            (hit.entity == obstacle
                && !is_blocked(hit.entity)
                && (def.skin_width..=def.step_height + 0.0001).contains(&rise))
            .then_some(stepped)
        };
        if let Some(candidate) = ordinary
            .filter(|(candidate, _)| candidate.y > start.y + def.skin_width)
            .map(|(candidate, _)| candidate)
            .or_else(corner)
            .or_else(|| ordinary.map(|(candidate, _)| candidate))
        {
            position = candidate;
            velocity = horizontal;
        }
    }
    if let Some(normal) = steep_contact {
        let gravity = Vec3::NEG_Y * def.gravity;
        velocity += (gravity - normal * gravity.dot(normal)) * dt;
    }
    let snap_distance = if (grounded || was_grounded) && !jump {
        def.step_height + def.skin_width * 2.0
    } else {
        def.skin_width * 4.0 + 0.01
    };
    let mut landing_probe = if mesh_moved {
        mesh_landing.unwrap_or_default()
    } else if !jump && (grounded || was_grounded || velocity.y <= 0.1) {
        cast_down(
            queries,
            &actor.collider,
            position,
            snap_distance,
            &filter,
            min_up,
            is_blocked,
        )
    } else {
        GroundProbe::default()
    };
    if !interrupted_low_ledge
        && direction.length_squared() <= 0.0001
        && let Some(ledge) = actor.motor.low_ledge
        && ledge.contact.phase != LowLedgePhase::Mounted
        && ledge.top_contact(&landing_probe).is_some()
        && let Some(candidate) = settle_low_ledge(
            queries,
            &actor.collider,
            def,
            &filter,
            ledge,
            (start, position, height),
            dt,
        )
    {
        let support = cast_down(
            queries,
            &actor.collider,
            candidate,
            snap_distance,
            &filter,
            min_up,
            is_blocked,
        );
        if ledge.top_contact(&support).is_some() {
            actor.motor.settled_horizontal_velocity = Some((candidate - start).with_y(0.0) / dt);
            position = candidate;
            landing_probe = support;
        }
    }

    let landing = landing_probe.walkable;
    actor.motor.state.grounded = landing.is_some();
    actor.motor.released_support =
        released.filter(|release| landing.is_some_and(|hit| hit.entity == release.entity));
    actor.motor.fall_peak = actor.motor.fall_peak.max(foot_y);
    let initial_fall = !actor.motor.airborne
        && !was_grounded
        && actor.motor.fall_peak - foot_y > def.step_height + def.skin_width * 2.0;
    if jump || (!actor.motor.state.grounded && (was_grounded || initial_fall)) {
        actor.motor.airborne = true;
        actor.motor.state.motion_changes[0] = Some(MotionChange::Takeoff {
            cause: if jump {
                TakeoffCause::Jump
            } else {
                TakeoffCause::Ledge
            },
        });
    }
    if let Some(hit) = landing {
        // A valid nearby floor can support a capsule at a ramp seam while the
        // convex edge still blocks downward travel. Never snap through that
        // nearer geometry to reach the floor behind it.
        let snap = landing_probe
            .closest
            .map_or(hit.distance, |first| first.distance);
        position.y -= (snap - def.skin_width).max(0.0);
        if let Some((plane, entity)) = landing_probe.support_plane() {
            actor.motor.state.ground_support = Some(plane);
            actor.motor.state.ground_support_entity = Some(entity);
        }
        let landed_foot = position.y - height * 0.5;
        let fall = (actor.motor.fall_peak - landed_foot).max(0.0);
        if actor.motor.airborne {
            let slot = usize::from(actor.motor.state.motion_changes[0].is_some());
            actor.motor.state.motion_changes[slot] = Some(MotionChange::Landed {
                fall_height_m: fall,
                impact_speed_mps: contact_impact.unwrap_or(descending_speed),
            });
            actor.motor.airborne = false;
            if is_roll_drop(
                fall,
                ROLL_MIN_DROP_METERS,
                ROLL_MAX_DROP_METERS.min(def.damage_fall_height),
            ) {
                actor.motor.roll_remaining = ROLL_CONTROL_LOCK_SECONDS;
                velocity.x = 0.0;
                velocity.z = 0.0;
            }
        }
        if !was_grounded && fall > def.damage_fall_height {
            let damage = 100.0 * (fall - def.damage_fall_height)
                / (def.lethal_fall_height - def.damage_fall_height);
            actor.motor.state.health = (actor.motor.state.health - damage).max(0.0);
        }
        actor.motor.fall_peak = landed_foot;
        // Apply a tangent only to the nearest walkable contact. At a seam the
        // farther floor provides support continuity, while collision projection
        // and steep gravity still determine motion along the nearer edge.
        if landing_probe.closest_support().is_some() {
            velocity.y = -(velocity.x * hit.normal1.x + velocity.z * hit.normal1.z) / hit.normal1.y;
        }
        if let Ok((_, support_position, rotation, _)) = queries.colliders.get(hit.entity) {
            actor.motor.support = Some(Support {
                entity: hit.entity,
                position: support_position.0,
                rotation: rotation.0,
                point: position,
            });
        }
    }
    actor.motor.state.velocity = velocity;
    if let Some(mut ledge) = actor.motor.low_ledge.take()
        && actor.motor.state.health > 0.0
        && !interrupted_low_ledge
    {
        if actor.motor.state.grounded {
            if let Some(hit) = ledge.top_contact(&landing_probe)
                && let Some(delta) = ledge.inset_delta(position, def.radius + def.skin_width)
            {
                if hit.normal1.y > 0.999_9 && delta.length_squared() <= 1e-6 {
                    if ledge.contact.phase == LowLedgePhase::Mounted {
                        ledge.mounted_seconds -= dt;
                    }
                    ledge.contact.phase = LowLedgePhase::Mounted;
                    if ledge.mounted_seconds > 0.0 {
                        actor.motor.low_ledge = Some(ledge);
                    }
                } else if ledge.contact.phase != LowLedgePhase::Mounted {
                    let remaining = ledge.settle_remaining.unwrap_or(LOW_LEDGE_SETTLE_SECONDS) - dt;
                    if remaining > 0.0 {
                        ledge.settle_remaining = Some(remaining);
                        actor.motor.low_ledge = Some(ledge);
                    }
                }
            }
        } else if ledge.contact.phase != LowLedgePhase::Mounted && ledge.settle_remaining.is_none()
        {
            ledge.contact.phase = if velocity.y > 0.0 {
                LowLedgePhase::Rising
            } else {
                LowLedgePhase::Falling
            };
            actor.motor.low_ledge = Some(ledge);
        }
    }
    let movement = alive
        .then_some(input.movement)
        .filter(|m| m[0] * m[0] + m[1] * m[1] > 0.0001);
    // Walking keeps the camera heading for deliberate side and backward steps.
    // Running and sprinting use the physical travel direction outside aiming.
    let face_view = input.aim || (input.walk && movement.is_some());
    if actor.motor.state.health > 0.0 && !rolling && !slipping && actor.motor.roll_remaining == 0.0
    {
        actor.motor.state.body_yaw = body_yaw(
            actor.motor.state.body_yaw,
            input.view_yaw,
            movement,
            face_view,
            dt,
        );
    }
    actor.position = position;
}

/// Angular speed of ordinary adjustments and aimed turns (radians per second).
pub const BODY_TURN_RADIANS_PER_SECOND: f32 = 10.0;

/// The body's facing after one step. Aiming turns it to the camera. Moving
/// without aiming turns it to run where it goes (running backwards and
/// sideways while facing the camera looked wrong: a strafe is for aiming);
/// standing still it keeps its facing.
pub fn body_yaw(
    previous: f32,
    view_yaw: f32,
    movement: Option<[f32; 2]>,
    aim: bool,
    dt: f32,
) -> f32 {
    use std::f32::consts::{PI, TAU};
    let target = if aim {
        Some(view_yaw)
    } else {
        movement.map(|m| view_yaw + (-m[0]).atan2(m[1]))
    };
    let Some(target) = target.filter(|t| t.is_finite()) else {
        return previous.rem_euclid(TAU);
    };
    let delta = (target - previous + PI).rem_euclid(TAU) - PI;
    let speed = if !aim && delta.abs() > 0.6 {
        20.0
    } else {
        BODY_TURN_RADIANS_PER_SECOND
    };
    let step = speed * dt.max(0.0);
    (previous + delta.clamp(-step, step)).rem_euclid(TAU)
}

/// Keep backpedalling and side steps within their anatomical speed range, without
/// altering forward running, walking, diagonal input magnitude or air momentum.
fn directional_speed(def: &CharacterDefinition, movement: [f32; 2], speed: f32) -> f32 {
    let length = (movement[0] * movement[0] + movement[1] * movement[1]).sqrt();
    if length < 0.0001 {
        return speed;
    }
    let forward = movement[1] / length;
    let factor = if forward < 0.0 {
        def.lateral_speed_factor + (def.backward_speed_factor - def.lateral_speed_factor) * -forward
    } else {
        def.lateral_speed_factor + (1.0 - def.lateral_speed_factor) * forward
    };
    speed * factor
}
