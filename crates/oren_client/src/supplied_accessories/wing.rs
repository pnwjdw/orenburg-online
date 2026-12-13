//! Limit forward wing motion at the exact measured attachments.

mod limit;

use super::{Item, Result};
use bevy::{
    animation::{AnimatedBy, AnimationTargetId},
    app::AnimationSystems,
    prelude::*,
    transform::TransformSystems,
};
use oren_characters::view::accessories::original_wing_nodes;

#[derive(Component)]
struct ForwardLimit(f32);

#[derive(Component)]
struct WingTrack {
    root: Entity,
    neutral: Quat,
    authored_rotation: Option<Quat>,
}

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PostUpdate,
        (
            restore_authored_rotation.before(AnimationSystems),
            limit_forward_rotation
                .after(AnimationSystems)
                .before(TransformSystems::Propagate),
        )
            .chain(),
    );
}

pub(super) fn bind_targets(world: &mut World, root: Entity, player: Entity, item: &Item) -> Result {
    let Some(names) = original_wing_nodes(&item.id, &item.sha256) else {
        return Ok(());
    };
    let attach = named_child(world, player, "attachment")?;
    let target = |name| {
        let entity = named_child(world, attach, name)?;
        if world.get::<AnimatedBy>(entity).map(|animation| animation.0) != Some(player)
            || world.get::<AnimationTargetId>(entity).is_none()
        {
            return Err("Крыло не связано со своим исходным проигрывателем".to_owned());
        }
        let neutral = world
            .get::<Transform>(entity)
            .filter(|pose| limit::unit_quaternion(pose.rotation))
            .ok_or("Крыло не имеет исходного базиса")?
            .rotation;
        Ok((entity, neutral))
    };
    let targets = [target(names[0])?, target(names[1])?];
    for (entity, neutral) in targets {
        world.entity_mut(entity).insert(WingTrack {
            root,
            neutral,
            authored_rotation: None,
        });
    }
    Ok(())
}

fn named_child(world: &World, parent: Entity, expected: &str) -> Result<Entity> {
    let mut matching = world
        .get::<Children>(parent)
        .ok_or("Исходный узел крыльев не содержит детей")?
        .iter()
        .filter(|&entity| {
            world
                .get::<Name>(entity)
                .is_some_and(|name| name.as_str() == expected)
        });
    let entity = matching
        .next()
        .ok_or("В исходной иерархии нет узла крыльев")?;
    if matching.next().is_some() {
        return Err("Повторился узел исходных крыльев".to_owned());
    }
    Ok(entity)
}

pub(super) fn set_limit(world: &mut World, root: Entity, value: Option<f32>) {
    if world.get::<ForwardLimit>(root).map(|limit| limit.0) == value {
        return;
    }
    let mut entity = world.entity_mut(root);
    if let Some(radians) = value {
        entity.insert(ForwardLimit(radians));
    } else {
        entity.remove::<ForwardLimit>();
    }
}

fn restore_authored_rotation(mut targets: Query<(&mut WingTrack, &mut Transform)>) {
    // A paused or loading graph may omit a sample. Always start from its last
    // real value so a previous procedural result cannot feed back into itself.
    for (mut track, mut transform) in &mut targets {
        if let Some(authored) = track.authored_rotation {
            transform.rotation = authored;
            track.authored_rotation = None;
        }
    }
}

fn limit_forward_rotation(
    limits: Query<&ForwardLimit>,
    mut targets: Query<(&mut WingTrack, &mut Transform)>,
) {
    for (mut track, mut transform) in &mut targets {
        let Ok(limit) = limits.get(track.root) else {
            continue;
        };
        let authored = transform.rotation;
        let corrected = limit::forward_rotation(authored, track.neutral, limit.0);
        if corrected != authored && limit::unit_quaternion(corrected) {
            track.authored_rotation = Some(authored);
            transform.rotation = corrected;
        }
    }
}
