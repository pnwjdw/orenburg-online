//! Authoritative controls for independently reviewed stock hinges.

use super::{AuthoritativePlayer, PlacedVehicle, SimError, WorldVehicles, cargo_bed, riding};
use avian3d::{
    collision::collider::contact_query::intersection_test,
    prelude::{Collider, LinearVelocity, Position, Rotation, Sensor},
};
use bevy_ecs::prelude::*;
use bevy_math::{Quat, Vec3};
use oren_shared::{NetId, PlayerId, VehicleAction, VehiclePanel};
use oren_vehicles::{StockHinge, reviewed_panel_clearance, reviewed_stock_hinge};

const MAX_REACH: f32 = 1.40;
const STOPPED_MPS: f32 = 5.0 / 3.6;
const SWEEP_STEP_RADIANS: f32 = std::f32::consts::PI / 36.0;

#[derive(Clone, Copy)]
pub(super) enum Request {
    Slot(VehiclePanel),
    SeatDoor,
    Nearest,
    Lock,
}

impl Request {
    pub(super) fn from_action(action: VehicleAction) -> Option<Self> {
        match action {
            VehicleAction::Panel(slot) => Some(Self::Slot(slot)),
            VehicleAction::SeatDoor => Some(Self::SeatDoor),
            VehicleAction::NearbyPanel => Some(Self::Nearest),
            VehicleAction::Lock => Some(Self::Lock),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Body {
    entity: Entity,
    origin: Vec3,
    rotation: Quat,
    speed: f32,
}

impl Body {
    fn find(world: &World, entity: Entity) -> Option<Self> {
        Some(Self {
            entity,
            origin: world.get::<Position>(entity)?.0,
            rotation: world.get::<Rotation>(entity)?.0,
            speed: world.get::<LinearVelocity>(entity)?.0.length(),
        })
    }

    fn local(self, position: Vec3) -> Vec3 {
        self.rotation.inverse() * (position - self.origin)
    }
}

struct Target {
    id: NetId,
    body: Body,
    owner: PlayerId,
    slot: Option<(VehiclePanel, StockHinge)>,
    distance_squared: f32,
}

fn distance_squared(actor: Vec3, bounds: [Vec3; 2]) -> f32 {
    actor.distance_squared(actor.clamp(bounds[0], bounds[1]))
}

fn target(
    world: &World,
    id: NetId,
    car: &PlacedVehicle,
    actor: Vec3,
    request: Request,
) -> Option<Target> {
    let body = Body::find(world, car.entity)?;
    let local = body.local(actor);
    let hinge = |slot: VehiclePanel| {
        let value = reviewed_stock_hinge(car.model.as_str(), &car.model_sha256, slot.node())?;
        Some((
            slot,
            value,
            distance_squared(local, value.bounds.map(Vec3::from_array)),
        ))
    };
    let (slot, distance_squared) = match request {
        Request::Lock => {
            hinge(VehiclePanel::DoorFrontLeft)?;
            (None, distance_squared(local, car.bounds))
        }
        Request::Slot(slot) => {
            let (slot, profile, distance) = hinge(slot)?;
            (Some((slot, profile)), distance)
        }
        Request::Nearest => {
            let (slot, profile, distance) = VehiclePanel::ALL
                .into_iter()
                .filter_map(hinge)
                .min_by(|a, b| a.2.total_cmp(&b.2))?;
            (Some((slot, profile)), distance)
        }
        Request::SeatDoor => return None,
    };
    Some(Target {
        id,
        body,
        owner: car.owner,
        slot,
        distance_squared,
    })
}

fn select(world: &World, actor: Entity, request: Request) -> Option<Target> {
    let position = world.get::<Position>(actor)?.0;
    let cars = &world.resource::<WorldVehicles>().0;
    if let Some((id, door)) = riding::panel_seat(world, actor) {
        let request = match request {
            Request::SeatDoor => Request::Slot(door),
            Request::Nearest => return None,
            other => other,
        };
        return target(world, id, cars.get(&id)?, position, request);
    }
    let player = &world.get::<AuthoritativePlayer>(actor)?.snapshot;
    if !player.grounded || player.health <= 0.0 {
        return None;
    }
    cars.iter()
        .filter_map(|(&id, car)| target(world, id, car, position, request))
        .filter(|target| target.distance_squared <= MAX_REACH.powi(2))
        .min_by(|a, b| a.distance_squared.total_cmp(&b.distance_squared))
}

pub(super) fn toggle(
    world: &mut World,
    actor: Entity,
    request: Request,
) -> Result<String, SimError> {
    let target = select(world, actor, request)
        .ok_or_else(|| SimError::Gameplay("Рядом нет доступной створки".into()))?;
    if target.body.speed >= STOPPED_MPS || (target.body.rotation * Vec3::Y).y < 0.9 {
        return Err(SimError::Gameplay("Сначала остановите машину".into()));
    }
    let car = &world.resource::<WorldVehicles>().0[&target.id];
    let state = car.panels;
    if let Some((slot, profile)) = target.slot {
        let sweep = reviewed_panel_clearance(
            car.model.as_str(),
            &car.model_sha256,
            slot.node(),
            &car.parts,
        )
        .unwrap_or(profile);
        let opened = state.open(slot);
        if state.locked() && !opened {
            return Err(SimError::Gameplay("Машина заперта".into()));
        }
        let tailgate_model = (slot == VehiclePanel::Trunk).then(|| car.model.clone());
        let clear = world
            .run_system_cached_with(arc_clear, (target.body, sweep))
            .map_err(|_| SimError::Invariant("panel clearance query"))?;
        if !clear {
            return Err(SimError::Gameplay(
                "Повороту створки мешает препятствие".into(),
            ));
        }
        if let Some(model) = tailgate_model {
            cargo_bed::set_tailgate(world, target.body.entity, &model, !opened)?;
        }
        let mut state = state;
        state.set_open(slot, !opened);
        let message = if opened {
            "Створка закрыта"
        } else {
            "Створка открыта"
        };
        set(world, target.id, state)?;
        Ok(message.into())
    } else {
        let owner = world
            .get::<AuthoritativePlayer>(actor)
            .ok_or(SimError::Invariant("vehicle lock player"))?;
        if owner.snapshot.identity.player != target.owner {
            return Err(SimError::Gameplay("Замок доступен владельцу машины".into()));
        }
        let mut state = state;
        let locked = !state.locked();
        state.set_locked(locked);
        set(world, target.id, state)?;
        Ok(if locked {
            "Машина заперта"
        } else {
            "Машина открыта"
        }
        .into())
    }
}

fn set(world: &mut World, id: NetId, state: oren_shared::VehiclePanels) -> Result<(), SimError> {
    let mut cars = world.resource_mut::<WorldVehicles>();
    cars.0
        .get_mut(&id)
        .ok_or(SimError::Invariant("vehicle panel target"))?
        .panels = state;
    Ok(())
}

fn arc_clear(
    In((body, hinge)): In<(Body, StockHinge)>,
    colliders: Query<(Entity, &Collider, &Position, &Rotation), Without<Sensor>>,
) -> bool {
    let [low, high] = hinge.bounds.map(Vec3::from_array);
    let pivot = Vec3::from_array(hinge.pivot);
    let local_centre = (low + high) * 0.5 - pivot;
    let axis = Vec3::from_array(hinge.axis);
    let steps = (hinge.angle.abs() / SWEEP_STEP_RADIANS).ceil() as u32;
    let margin = 0.5 * hinge.radius * SWEEP_STEP_RADIANS;
    let size = high - low + Vec3::splat(2.0 * margin);
    let panel = Collider::cuboid(size.x, size.y, size.z);
    (0..=steps).all(|step| {
        let turn = Quat::from_axis_angle(axis, hinge.angle * step as f32 / steps as f32);
        let centre = body.origin + body.rotation * (pivot + turn * local_centre);
        let rotation = body.rotation * turn;
        colliders
            .iter()
            .all(|(entity, collider, position, orientation)| {
                entity == body.entity
                    || !intersection_test(
                        &panel,
                        centre,
                        rotation,
                        collider,
                        position.0,
                        orientation.0,
                    )
                    .unwrap_or(true)
            })
    })
}
