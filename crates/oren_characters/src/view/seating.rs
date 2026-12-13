use super::{AnimationPreview, CharacterSeatFrame, CharacterVisual, models::ModelInstance};
use bevy::prelude::*;

/// The real pelvis, which may be part of the native skeleton or the shared rig.
#[derive(Component)]
pub(super) struct SeatPelvis(pub(super) Entity);

/// Keep authored seated poses attached to the cabin hip, independent of rig proportions.
pub(super) fn align(world: &mut World) {
    if world
        .get_resource::<CharacterSeatFrame>()
        .is_none_or(|seats| seats.0.is_empty())
    {
        return;
    }
    let candidates = world
        .query::<(Entity, &ModelInstance, &SeatPelvis)>()
        .iter(world)
        .filter(|(_, instance, _)| instance.bound)
        .map(|(model, instance, pelvis)| (model, instance.owner, pelvis.0))
        .collect::<Vec<_>>();
    for (model, owner, pelvis) in candidates {
        if world.get::<AnimationPreview>(owner).is_some()
            || world.get::<CharacterVisual>(owner).is_none_or(|visual| {
                !world
                    .resource::<CharacterSeatFrame>()
                    .0
                    .contains_key(&visual.id())
            })
        {
            continue;
        }
        if let Some(offset) = model_space_pelvis(world, model, pelvis)
            && let Some(mut transform) = world.get_mut::<Transform>(model)
        {
            transform.translation = -(transform.rotation * (transform.scale * offset));
        }
    }
}

fn model_space_pelvis(world: &World, model: Entity, pelvis: Entity) -> Option<Vec3> {
    let mut point = Vec3::ZERO;
    let mut joint = pelvis;
    for _ in 0..16 {
        if joint == model {
            return point.is_finite().then_some(point);
        }
        point = world
            .get::<Transform>(joint)?
            .to_matrix()
            .transform_point3(point);
        joint = world.get::<ChildOf>(joint)?.parent();
    }
    None
}
