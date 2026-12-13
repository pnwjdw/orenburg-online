//! Retarget local source keys while keeping the proportions of the selected original model.

use super::motion_bank_reader::{Clip, JOINTS, Joint, Pose};
use bevy::{
    math::Affine3A,
    prelude::{Quat, Vec3},
};
use std::{collections::BTreeMap, error::Error};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct TargetJoint<'a> {
    pub name: &'a str,
    pub parent: Option<usize>,
    pub world: Affine3A,
}

struct Binding {
    source_parent: Option<usize>,
    source_local: Pose,
    source_world_bind: Quat,
    target_world_bind: Quat,
    target_parent_bind: Quat,
    target_position: Vec3,
    parent_space: Quat,
}

pub struct Retarget {
    joints: [usize; JOINTS],
    binding: [Binding; JOINTS],
}

impl Retarget {
    pub fn new(source: &[Joint; JOINTS], target: &[TargetJoint<'_>]) -> Result<Self> {
        let mut names = BTreeMap::new();
        for (i, node) in target
            .iter()
            .enumerate()
            .filter(|(_, node)| !node.name.is_empty())
        {
            if names.insert(node.name, i).is_some() {
                return Err("Повторное имя узла при переносе движения".into());
            }
        }
        let mut joints = [0; JOINTS];
        let mut bindings = Vec::<Binding>::with_capacity(JOINTS);
        for (i, source) in source.iter().enumerate() {
            let index = *names
                .get(source.name.as_str())
                .ok_or("Нет исходной кости в модели")?;
            let node = &target[index];
            let parent_index = node.parent.ok_or("Нет родительского узла кости")?;
            let parent = target
                .get(parent_index)
                .ok_or("Родитель кости выходит за пределы модели")?;
            if source
                .parent
                .is_some_and(|value| joints[value] != parent_index)
            {
                return Err("Иерархия движения отличается от исходного скина".into());
            }
            let target_world_bind = node.world.to_scale_rotation_translation().1;
            let target_parent_bind = parent.world.to_scale_rotation_translation().1;
            let source_parent_bind = source
                .parent
                .map_or(Quat::IDENTITY, |value| bindings[value].source_world_bind);
            let source_local = source.pose();
            let source_world_bind = (source_parent_bind * source_local.rotation).normalize();
            let position = parent
                .world
                .inverse()
                .transform_point3(node.world.translation.into());
            if !position.is_finite()
                || !target_world_bind.is_finite()
                || !target_parent_bind.is_finite()
            {
                return Err("Некорректная базовая поза модели".into());
            }
            joints[i] = index;
            bindings.push(Binding {
                source_parent: source.parent,
                source_local,
                source_world_bind,
                target_world_bind,
                target_parent_bind,
                target_position: position,
                parent_space: target_parent_bind.inverse() * source_parent_bind,
            });
        }
        let binding = bindings
            .try_into()
            .map_err(|_| "Неполная привязка исходных костей")?;
        Ok(Self { joints, binding })
    }

    fn frame(&self, input: &[Pose; JOINTS]) -> [Pose; JOINTS] {
        let mut source_world = [Quat::IDENTITY; JOINTS];
        let mut target_world = [Quat::IDENTITY; JOINTS];
        std::array::from_fn(|i| {
            let binding = &self.binding[i];
            let active = input[i];
            let source_parent = binding
                .source_parent
                .map_or(Quat::IDENTITY, |parent| source_world[parent]);
            let target_parent = binding
                .source_parent
                .map_or(binding.target_parent_bind, |parent| target_world[parent]);
            source_world[i] = (source_parent * active.rotation).normalize();
            target_world[i] =
                (source_world[i] * binding.source_world_bind.inverse() * binding.target_world_bind)
                    .normalize();
            Pose {
                rotation: (target_parent.inverse() * target_world[i]).normalize(),
                position: binding.target_position
                    + binding.parent_space * (active.position - binding.source_local.position),
            }
        })
    }

    pub fn sample(&self, clip: &Clip, seconds: f32) -> Option<[(usize, Pose); JOINTS]> {
        let (first, second, blend) = clip.sample(seconds)?;
        let first = self.frame(first);
        let second = if blend > 0.0 {
            self.frame(second)
        } else {
            first
        };
        Some(std::array::from_fn(|i| {
            let a = first[i];
            let b = second[i];
            (
                self.joints[i],
                Pose {
                    rotation: a.rotation.slerp(b.rotation, blend),
                    position: a.position.lerp(b.position, blend),
                },
            )
        }))
    }
}
