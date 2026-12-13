//! Context-sensitive Y input. A refused attempt consumes the action, so it
//! cannot accidentally operate an unrelated panel behind a street object.
use super::*;
use oren_characters::sim::CharacterMotor;

fn refused(text: &str) -> SimError {
    SimError::Gameplay(text.to_owned())
}

fn feet(p: &PlayerSnapshot) -> Vec3 {
    Vec3::from_array(p.position) - Vec3::Y * (0.5 * p.capsule_height)
}

pub(super) fn carried(mut item: Object, p: &PlayerSnapshot) -> Object {
    let reach = p.capsule_radius + item.size[2] * 0.5 + 0.045;
    item.position = (Vec3::from_array(p.position)
        + Vec3::Y * 0.22
        + Quat::from_rotation_y(p.body_yaw) * Vec3::NEG_Z * reach)
        .to_array();
    item.yaw = p.body_yaw;
    item.support = Support::Held {
        player: p.identity.entity.get(),
    };
    item
}

pub(crate) fn action(
    world: &mut World,
    actor: Entity,
    action: VehicleAction,
) -> Option<Result<String, SimError>> {
    if crate::vehicle_world::riding::approaching_or_seated(world, actor) {
        return None;
    }
    let owner = world.get::<AuthoritativePlayer>(actor)?;
    if owner.snapshot.water.is_some() {
        return Some(Err(refused("Сначала выйдите на берег")));
    }
    let objs = world.get_resource::<Objects>()?;
    let p = &owner.snapshot;
    let owned = objs.owned(p.identity.entity.get());
    if action != VehicleAction::NearbyPanel {
        return owned.map(|_| Err(refused("Сначала освободите руки или встаньте со скамейки")));
    }
    let yaw = owner.input.view_yaw;
    let index = owned.or_else(|| oren_interact::nearest(&objs.items, feet(p).to_array(), yaw))?;
    if !crate::map_travel::idle(world)
        || !p.grounded
        || p.health <= 0.
        || p.crouched
        || p.low_ledge.is_some()
        || p.velocity[0].hypot(p.velocity[2]) > 0.35
        || owner.input.jump
        || owner.input.crouch
        || owner.input.aim
        || owner.input.fire
        || owner.input.reload
        || world
            .get::<CharacterMotor>(actor)
            .is_none_or(|m| m.roll_locked() || m.mid_route().is_some())
    {
        return Some(Err(refused("Остановитесь и встаньте на землю")));
    }
    let player = owner.snapshot();
    let result = world.resource_scope(|world, mut objects: Mut<Objects>| {
        let item = objects.items[index];
        if item.kind == Kind::Bench {
            bench(world, &mut objects, actor, index, &player)
        } else if item.kind == Kind::Gate {
            gate(world, &mut objects, actor, index, &player)
        } else if item.held_by(player.identity.entity.get()) {
            drop_item(world, &mut objects, actor, index, &player, yaw)
        } else {
            pick_up(world, &mut objects, actor, index, &player)
        }
    });
    if result.is_ok() && super::busy(world) {
        crate::commands::gestures::cancel(world);
        let Some(mut actor) = world.get_mut::<AuthoritativePlayer>(actor) else {
            return Some(Err(SimError::Invariant("interaction actor")));
        };
        actor.input = restricted(actor.input, false);
        actor.pressed_inputs = Default::default();
    }
    Some(result)
}

fn pick_up(
    world: &mut World,
    objects: &mut Objects,
    actor: Entity,
    index: usize,
    p: &PlayerSnapshot,
) -> Result<String, SimError> {
    let item = objects.items[index];
    let body = objects.bodies.get(&item.id).copied();
    if !item.kind.portable()
        || world
            .get::<CharacterMotor>(actor)
            .is_some_and(|m| body.is_some() && m.state().ground_support_entity == body)
    {
        return Err(refused("Подойдите к предмету сбоку"));
    }
    let car = if let Support::Bed { vehicle, .. } = item.support {
        Some(
            cargo::vehicles(world)
                .into_iter()
                .find(|car| car.id == vehicle && car.stopped())
                .ok_or_else(|| refused("Дождитесь остановки машины"))?,
        )
    } else {
        None
    };
    let lifted = carried(item, p);
    if !space::route(world, actor, body, item, lifted, car)? {
        return Err(refused("Не хватает места, чтобы поднять предмет"));
    }
    objects.fallback = (item.support == Support::Ground).then_some(item);
    objects.set(world, index, lifted);
    objects.slide.remove(&item.id);
    if let Some(car) = car {
        cargo::update_mass(world, &objects.items, &[car]);
    }
    Ok(format!("В руках — {} ({} кг)", item.kind.name(), item.mass))
}

fn drop_item(
    world: &mut World,
    objects: &mut Objects,
    actor: Entity,
    index: usize,
    p: &PlayerSnapshot,
    yaw: f32,
) -> Result<String, SimError> {
    let item = objects.items[index];
    let fwd = Quat::from_rotation_y(yaw) * Vec3::NEG_Z;
    let target = feet(p) + fwd * (p.capsule_radius + 0.64 + item.size[2] * 0.5);
    let cars = cargo::vehicles(world);
    if let Some((car, loaded)) = cargo::destination(&cars, item, feet(p), target) {
        if !car.stopped() {
            return Err(refused("Дождитесь остановки машины"));
        }
        if !cargo::separated(&objects.items, loaded)
            || !space::route(world, actor, None, item, loaded, Some(car))?
        {
            return Err(refused("В кузове мало места или мешает борт"));
        }
        objects.set(world, index, loaded);
        objects.fallback = None;
        cargo::update_mass(world, &objects.items, &[car]);
        return Ok(format!("В кузове — {}", item.kind.name()));
    }
    let placed = checked_ground(world, actor, item, target, yaw)?
        .ok_or_else(|| refused("Выберите свободное ровное место перед собой"))?;
    objects.set(world, index, placed);
    objects.fallback = None;
    Ok(format!("На земле — {}", item.kind.name()))
}

fn checked_ground(
    world: &mut World,
    actor: Entity,
    item: Object,
    target: Vec3,
    yaw: f32,
) -> Result<Option<Object>, SimError> {
    let mut placed = Object {
        position: (target + Vec3::Y * (item.size[1] * 0.5)).to_array(),
        support: Support::Ground,
        yaw,
        ..item
    };
    let Some(level) = space::ground(world, placed, None)? else {
        return Ok(None);
    };
    if level < 0. || (level - target.y).abs() > 0.45 {
        return Ok(None);
    }
    placed.position[1] = level + placed.size[1] * 0.5;
    Ok(space::route(world, actor, None, item, placed, None)?.then_some(placed))
}

fn bench(
    world: &mut World,
    objects: &mut Objects,
    actor: Entity,
    i: usize,
    p: &PlayerSnapshot,
) -> Result<String, SimError> {
    let mut item = objects.items[i];
    let body = objects
        .bodies
        .get(&item.id)
        .copied()
        .ok_or(SimError::Invariant("bench body"))?;
    let seated = item.occupied_by(p.identity.entity.get());
    if !seated {
        let local = Quat::from_rotation_y(-item.yaw) * (feet(p) - Vec3::from_array(item.seat()));
        if local.x.abs() > item.size[0] * 0.5 + 0.15
            || local.z > -item.size[2] * 0.5
            || local.z < -1.60
            || !(-0.75..=-0.16).contains(&local.y)
        {
            return Err(refused("Подойдите к скамейке спереди"));
        }
    }
    if !space::seat(world, actor, body, p, item)? {
        return Err(refused("К скамейке нет свободного прохода"));
    }
    item.support = if seated {
        Support::Ground
    } else {
        Support::Seated {
            player: p.identity.entity.get(),
        }
    };
    objects.set(world, i, item);
    Ok(if seated {
        "Вы встали"
    } else {
        "Вы сели на скамейку"
    }
    .into())
}

fn gate(
    world: &mut World,
    objects: &mut Objects,
    actor: Entity,
    i: usize,
    p: &PlayerSnapshot,
) -> Result<String, SimError> {
    let mut item = objects.items[i];
    if item.locked {
        return Err(refused("Калитка заперта"));
    }
    let body = objects
        .bodies
        .get(&item.id)
        .copied()
        .ok_or(SimError::Invariant("gate body"))?;
    let target = if item.open < 0.5 { 1. } else { 0. };
    let clear = space::gate(
        world,
        body,
        item,
        actor,
        Vec3::from_array(p.position),
        target,
    )?;
    item.blocked = !clear;
    if clear {
        item.open = target;
    }
    objects.set(world, i, item);
    if !clear {
        return Err(refused("Калитке мешает препятствие"));
    }
    Ok(if target > 0.5 {
        "Калитка открыта"
    } else {
        "Калитка закрыта"
    }
    .into())
}

pub(crate) fn release(world: &mut World, actor: Entity) -> Result<(), SimError> {
    if !busy(world) {
        return Ok(());
    }
    let p = world
        .get::<AuthoritativePlayer>(actor)
        .ok_or(SimError::Invariant("recover actor"))?
        .snapshot();
    world.resource_scope(|world, mut objects: Mut<Objects>| {
        let Some(i) = objects.owned(p.identity.entity.get()) else {
            return Ok(());
        };
        let item = objects.items[i];
        if item.kind == Kind::Bench {
            objects.set(
                world,
                i,
                Object {
                    support: Support::Ground,
                    ..item
                },
            );
            return Ok(());
        }
        for turn in [0., 1., -1., 2., -2., 3., -3., 4.] {
            let yaw = p.body_yaw + turn * std::f32::consts::FRAC_PI_4;
            let target = feet(&p) + Quat::from_rotation_y(yaw) * Vec3::NEG_Z * 1.1;
            if let Some(placed) = checked_ground(world, actor, item, target, yaw)? {
                objects.set(world, i, placed);
                objects.fallback = None;
                return Ok(());
            }
        }
        // An offshore fall can leave no accessible bank. Never spawn the item
        // inside a car now parked on its old spot or leave recovery deadlocked.
        let city = !world.contains_resource::<crate::arena::InstalledArena>();
        let origin = objects.fallback.take().or_else(|| {
            crate::object_catalog::initial(world, city)
                .ok()?
                .into_iter()
                .find(|o| o.id == item.id)
        });
        if let Some(mut previous) = origin {
            if let Some(y) = space::ground(world, previous, None)?
                && y >= 0.
            {
                previous.position[1] = y + previous.size[1] * 0.5;
                objects.set(world, i, previous);
            } else {
                objects.items.remove(i);
                objects.awaiting.get_or_insert_with(Vec::new).push(previous);
            }
            return Ok(());
        }
        Err(refused("Для груза не найдено свободное место"))
    })
}
