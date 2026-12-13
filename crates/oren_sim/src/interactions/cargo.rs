//! Chassis-local cargo. The usable deck is derived from the same five measured
//! boxes that form the collider. Loading never treats a car roof as a floor.
use super::*;
use crate::vehicle_world::VehicleSupport;
use avian3d::{
    collision::collider::contact_query::intersection_test,
    prelude::{AngularVelocity, CenterOfMass, Gravity, LinearVelocity, Mass, Sleeping},
};
use oren_shared::SurfaceShape;

#[derive(Clone, Copy)]
pub(super) struct Car {
    entity: Entity,
    pub(super) id: u64,
    pub(super) shape: SurfaceShape,
    pub(super) centre: Vec3,
    pub(super) rotation: Quat,
    position: Vec3,
    velocity: Vec3,
    mass_centre: Vec3,
    spin: Vec3,
}

impl Car {
    /// Highest corner of either rail or the tailgate in the current body pose.
    /// Read the real bars instead of assuming a fixed amount of lift.
    pub(super) fn rail_height(self) -> f32 {
        let up = (self.rotation.inverse() * Vec3::Y).abs();
        self.shape
            .boxes()
            .skip(2)
            .map(|part| {
                let centre =
                    self.position + self.rotation * (self.centre + Vec3::from_array(part.center));
                centre.y + up.dot(Vec3::from_array(part.size)) * 0.5
            })
            .fold(f32::NEG_INFINITY, f32::max)
    }
    fn velocity_at(self, local: Vec3) -> Vec3 {
        self.velocity + self.spin.cross(self.rotation * (local - self.mass_centre))
    }
    pub(super) fn stopped(self) -> bool {
        self.velocity.length() < 0.3
            && self.spin.length() < 0.15
            && (self.rotation * Vec3::Y).y > 0.94
    }
    fn update(self, item: &mut Object, local: Vec3, yaw: f32) {
        item.support = Support::Bed {
            vehicle: self.id,
            local: local.to_array(),
            yaw,
        };
        item.position = (self.position + self.rotation * local).to_array();
        let forward = self.rotation * Quat::from_rotation_y(yaw) * Vec3::NEG_Z;
        item.yaw = (-forward.x).atan2(-forward.z);
    }
}

pub(super) fn vehicles(world: &World) -> Vec<Car> {
    let mut list = Vec::new();
    sample(world, &mut list);
    list
}

pub(super) fn sample(world: &World, list: &mut Vec<Car>) {
    list.clear();
    list.extend(
        crate::vehicle_world::vehicle_bodies(world).filter_map(|entity| {
            let s = world.get::<VehicleSupport>(entity)?;
            Some(Car {
                entity,
                id: s.key().id.get(),
                shape: s.shape,
                centre: s.centre,
                rotation: world.get::<Rotation>(entity)?.0,
                position: world.get::<Position>(entity)?.0,
                velocity: world.get::<LinearVelocity>(entity)?.0,
                mass_centre: world.get::<CenterOfMass>(entity)?.0,
                spin: world.get::<AngularVelocity>(entity)?.0,
            })
        }),
    );
}

#[derive(Clone, Copy)]
struct Deck {
    min: Vec3,
    max: Vec3,
}

fn half(item: &Object, yaw: f32) -> Vec3 {
    let [x, y, z] = item.size;
    let (sin, cos) = yaw.sin_cos();
    Vec3::new(
        x * cos.abs() + z * sin.abs(),
        y,
        z * cos.abs() + x * sin.abs(),
    ) * 0.5
}

fn deck(shape: SurfaceShape, centre: Vec3, item: &Object, yaw: f32) -> Option<Deck> {
    let SurfaceShape::Bed(hull) = shape else {
        return None;
    };
    let mut parts = SurfaceShape::Bed(hull.closed_tailgate()).boxes();
    let floor = shape.boxes().next()?;
    let cab = parts.nth(1)?;
    let left = parts.next()?;
    let right = parts.next()?;
    let tail = parts.next()?;
    let extent = half(item, yaw) + Vec3::new(0.012, 0., 0.012);
    let height = floor.center[1] + 0.5 * floor.size[1] + extent.y;
    let front = cab.center[2] + 0.5 * cab.size[2];
    let rear = (tail.center[2] - 0.5 * tail.size[2]).min(floor.center[2] + 0.5 * floor.size[2]);
    let min = centre
        + Vec3::new(
            left.center[0] + left.size[0] * 0.5 + extent.x,
            height,
            front + extent.z,
        );
    let max = centre
        + Vec3::new(
            right.center[0] - right.size[0] * 0.5 - extent.x,
            height,
            rear - extent.z,
        );
    (min.x <= max.x && min.z <= max.z).then_some(Deck { min, max })
}

pub(crate) fn valid_load_bed(item: &Object, shape: SurfaceShape, centre: [f32; 3]) -> bool {
    let Support::Bed { local, yaw, .. } = item.support else {
        return false;
    };
    if !item.kind.portable() {
        return false;
    }
    let local = Vec3::from_array(local);
    deck(shape, Vec3::from_array(centre), item, yaw).is_some_and(|deck| {
        local.is_finite()
            && (local - local.clamp(deck.min, deck.max))
                .abs()
                .max_element()
                <= 0.002
    })
}

pub(super) fn separated(items: &[Object], candidate: Object) -> bool {
    let Support::Bed {
        vehicle,
        local,
        yaw,
    } = candidate.support
    else {
        return true;
    };
    let extent = half(&candidate, yaw);
    items.iter().all(|other| {
        let Support::Bed {
            vehicle: v,
            local: p,
            yaw: q,
        } = other.support
        else {
            return true;
        };
        if v != vehicle || candidate.id == other.id {
            return true;
        }
        let delta = (Vec3::from_array(p) - Vec3::from_array(local)).abs();
        let need = half(other, q) + extent;
        delta.x >= need.x + 0.005 || delta.z >= need.z + 0.005
    })
}

pub(crate) fn cargo_clear(items: &[Object]) -> bool {
    items.iter().all(|item| separated(items, *item))
}

pub(super) fn destination(
    cars: &[Car],
    item: Object,
    actor: Vec3,
    target: Vec3,
) -> Option<(Car, Object)> {
    cars.iter()
        .filter_map(|&car| {
            let bounds = deck(car.shape, car.centre, &item, 0.)?;
            let aim = car.rotation.inverse() * (target - car.position);
            let point = aim.clamp(bounds.min, bounds.max);
            let offset = (point - aim).with_y(0.).length();
            let mut loaded = item;
            car.update(&mut loaded, point, 0.);
            let delta = Vec3::from_array(loaded.position) - actor;
            if offset > 0.58
                || delta.with_y(0.).length() > 1.78
                || !(0.30..=1.65).contains(&delta.y)
            {
                return None;
            }
            Some((offset, car, loaded))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, car, item)| (car, item))
}

#[derive(Component, Clone, Copy)]
struct EmptyLoad {
    mass: f32,
    centre: Vec3,
}

pub(super) fn restore_mass(world: &mut World) {
    let cars: Vec<_> = world
        .query::<(Entity, &EmptyLoad)>()
        .iter(world)
        .map(|(id, dry)| (id, *dry))
        .collect();
    for (id, dry) in cars {
        world
            .entity_mut(id)
            .insert((Mass(dry.mass), CenterOfMass(dry.centre)))
            .remove::<(EmptyLoad, Sleeping)>();
    }
}

pub(super) fn update_mass(world: &mut World, items: &[Object], cars: &[Car]) {
    for car in cars {
        let mut load = 0.;
        let mut moment = Vec3::ZERO;
        for item in items {
            if let Support::Bed { vehicle, local, .. } = item.support
                && vehicle == car.id
            {
                load += item.mass;
                moment += Vec3::from_array(local) * item.mass;
            }
        }
        let entity = car.entity;
        let old = world.get::<EmptyLoad>(entity).copied();
        if old.is_none() && load == 0. {
            continue;
        }
        let (Some(mass), Some(centre)) =
            (world.get::<Mass>(entity), world.get::<CenterOfMass>(entity))
        else {
            continue;
        };
        let dry = old.unwrap_or(EmptyLoad {
            mass: mass.0,
            centre: centre.0,
        });
        let total = dry.mass + load;
        let weighted = if load == 0. {
            dry.centre
        } else {
            (dry.centre * dry.mass + moment) / total
        };
        if total != mass.0 || weighted != centre.0 {
            world
                .entity_mut(entity)
                .insert((Mass(total), CenterOfMass(weighted)))
                .remove::<Sleeping>();
        }
        if old.is_none() {
            world.entity_mut(entity).insert(dry);
        } else if load == 0. {
            world.entity_mut(entity).remove::<EmptyLoad>();
        }
    }
}

pub(super) struct Slide {
    chassis_velocity: Vec3,
    relative: Vec3,
}

fn slide(item: &mut Object, car: Car, record: &mut Slide, gravity: Vec3) {
    let Support::Bed { local, yaw, .. } = item.support else {
        return;
    };
    let Some(bounds) = deck(car.shape, car.centre, item, yaw) else {
        return;
    };
    let dt = 1. / oren_shared::SIMULATION_HZ as f32;
    let local = Vec3::from_array(local);
    let velocity = car.velocity_at(local);
    let acceleration = (velocity - record.chassis_velocity) / dt;
    record.chassis_velocity = velocity;
    let apparent = car.rotation.inverse() * (gravity - acceleration);
    let lateral = apparent.with_y(0.);
    let normal = (-apparent.y).max(0.);
    // Coulomb friction. At rest stiction balances weak gradients and idle vibration.
    if record.relative.length() < 0.02 && lateral.length() < 0.52 * normal {
        record.relative = Vec3::ZERO;
    } else {
        let unconstrained = record.relative + lateral * dt;
        record.relative = unconstrained.normalize_or_zero()
            * (unconstrained.length() - 0.39 * normal * dt).clamp(0., 6.);
    }
    let desired = local + record.relative * dt;
    let point = desired.clamp(bounds.min, bounds.max);
    if point.x != desired.x {
        record.relative.x = 0.;
    }
    if point.z != desired.z {
        record.relative.z = 0.;
    }
    car.update(item, point, yaw);
}

fn strikes(world: &World, car: Car, previous: Vec3, item: Object) -> bool {
    let point = Vec3::from_array(item.position);
    let delta = point - (car.position + car.rotation * car.centre);
    if delta.length_squared() > 12. * 12.
        || previous.with_y(0.).length() < 2.5
        || delta.dot(previous) <= 0.
    {
        return false;
    }
    let Some(shell) = world.get::<Collider>(car.entity) else {
        return false;
    };
    let [x, y, z] = item.size;
    let target = Collider::cuboid(x + 0.02, y, z + 0.02);
    intersection_test(
        shell,
        car.position,
        car.rotation,
        &target,
        point,
        Quat::from_rotation_y(item.yaw),
    )
    .unwrap_or(false)
}

pub(super) fn step(world: &mut World, objects: &mut Objects, cars: &[Car]) {
    for i in 0..objects.items.len() {
        let mut item = objects.items[i];
        if let Support::Bed {
            vehicle,
            local,
            yaw,
        } = item.support
            && let Some(car) = cars.iter().find(|car| car.id == vehicle).copied()
        {
            let record = objects.slide.entry(item.id).or_insert(Slide {
                chassis_velocity: car.velocity_at(Vec3::from_array(local)),
                relative: Vec3::ZERO,
            });
            slide(&mut item, car, record, world.resource::<Gravity>().0);
            if !separated(&objects.items, item) {
                record.relative = Vec3::ZERO;
                car.update(&mut item, Vec3::from_array(local), yaw);
            }
            objects.items[i] = item;
        } else if matches!(item.kind, Kind::Barrier | Kind::Bin)
            && !item.broken
            && cars.iter().any(|&car| {
                strikes(
                    world,
                    car,
                    objects
                        .previous
                        .get(&car.id)
                        .copied()
                        .unwrap_or(car.velocity),
                    item,
                )
            })
        {
            item.broken = true;
            objects.set(world, i, item);
        }
    }
    objects
        .previous
        .retain(|id, _| cars.binary_search_by_key(id, |car| car.id).is_ok());
    objects
        .previous
        .extend(cars.iter().map(|car| (car.id, car.velocity)));
    update_mass(world, &objects.items, cars);
}
