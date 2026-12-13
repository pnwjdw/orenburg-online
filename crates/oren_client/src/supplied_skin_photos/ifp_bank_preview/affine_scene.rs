//! Exact post-propagation transform overrides for the owned ANP3 preview.
use bevy::{
    camera::visibility::VisibilitySystems, math::Affine3A, prelude::*, transform::TransformSystems,
};
use std::collections::{BTreeMap, VecDeque};

#[derive(Resource, Default)]
struct PreviewQueue {
    next: Option<AffineFrame>,
    previous: Option<Entity>,
}

struct AffineFrame {
    scene: Entity,
    local: BTreeMap<Entity, Affine3A>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, SystemSet)]
pub(in crate::supplied_skin_photos) struct ApplyExactPreview;

pub(crate) fn install(app: &mut App) {
    app.init_resource::<PreviewQueue>().add_systems(
        PostUpdate,
        apply_queued_pose
            .after(TransformSystems::Propagate)
            .before(VisibilitySystems::CheckVisibility)
            .in_set(ApplyExactPreview),
    );
}

pub(super) fn queue(world: &mut World, scene: Entity, local: BTreeMap<Entity, Affine3A>) {
    world.resource_mut::<PreviewQueue>().next = Some(AffineFrame { scene, local });
}

fn apply_queued_pose(world: &mut World) {
    let (next, previous) = {
        let mut queue = world.resource_mut::<PreviewQueue>();
        let next = queue.next.take();
        let previous =
            std::mem::replace(&mut queue.previous, next.as_ref().map(|frame| frame.scene));
        (next, previous)
    };
    if let Some(previous) = previous
        && next.as_ref().is_none_or(|frame| frame.scene != previous)
    {
        apply_affine_pose(world, previous, &BTreeMap::new());
    }
    if let Some(frame) = next
        && !apply_affine_pose(world, frame.scene, &frame.local)
    {
        world.resource_mut::<PreviewQueue>().previous = None;
        apply_affine_pose(world, frame.scene, &BTreeMap::new());
    }
}

fn apply_affine_pose(
    world: &mut World,
    scene: Entity,
    overrides: &BTreeMap<Entity, Affine3A>,
) -> bool {
    let Some(anchor) = world
        .get::<GlobalTransform>(scene)
        .map(GlobalTransform::affine)
    else {
        return false;
    };
    let mut pending = VecDeque::new();
    if let Some(children) = world.get::<Children>(scene) {
        pending.extend(children.iter().map(|child| (child, anchor)));
    }
    let mut updates = Vec::new();
    let mut used = 0;
    while let Some((entity, world_parent)) = pending.pop_front() {
        if updates.len() >= 128 || world.get::<GlobalTransform>(entity).is_none() {
            return false;
        }
        let local = match overrides.get(&entity) {
            Some(&affine) => {
                used += 1;
                affine
            }
            None => match world.get::<Transform>(entity) {
                Some(transform) => transform.compute_affine(),
                None => return false,
            },
        };
        let global = world_parent * local;
        if !global.is_finite() {
            return false;
        }
        updates.push((entity, global));
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter().map(|child| (child, global)));
        }
    }
    if used != overrides.len() {
        return false;
    }
    for (entity, affine) in updates {
        if let Some(mut computed) = world.get_mut::<GlobalTransform>(entity) {
            let exact = GlobalTransform::from(Mat4::from(affine));
            if *computed != exact {
                *computed = exact;
            }
        }
    }
    true
}
