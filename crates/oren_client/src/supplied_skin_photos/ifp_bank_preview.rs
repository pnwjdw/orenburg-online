//! Preview skeletal animation clips on the selected character.

use super::{
    ReadyPreview, Result,
    ifp_bank_reader::{Bank, Bone, Clip, Motion},
    motion_bank_preview::{Framing, Playback},
};
use bevy::prelude::*;

pub(super) mod affine_scene;
use oren_characters::supplied_skins::Source;
use std::{collections::BTreeMap, path::Path};

const EMBEDDED: &str = "Amazing_Online/Loose_Assets/Animations_IFP/anim/emotions.ifp/";

pub(super) struct Library {
    bank: Bank,
    selected: Option<usize>,
    active: Option<Playing>,
}

struct Playing {
    index: usize,
    clip: Clip,
    joints: Vec<Entity>,
    bindings: Vec<Bone>,
    framing: Framing,
}

impl Library {
    pub(super) fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            bank: Bank::open(root)?,
            selected: None,
            active: None,
        })
    }

    pub(super) fn entries(&self, skip_embedded: bool) -> impl Iterator<Item = (usize, &str)> {
        self.bank
            .motions()
            .iter()
            .enumerate()
            .filter_map(move |(index, motion)| {
                if skip_embedded
                    && motion
                        .aliases
                        .iter()
                        .any(|alias| alias.starts_with(EMBEDDED))
                {
                    return None;
                }
                Some((index, motion_name(motion)?))
            })
    }

    pub(super) fn additional_names(&self, index: usize) -> impl Iterator<Item = &str> {
        self.bank.motions()[index]
            .aliases
            .iter()
            .skip(1)
            .filter_map(|path| path.rsplit_once('/').map(|(_, name)| name))
    }

    pub(super) fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }

    pub(super) fn duration(&self) -> Option<f32> {
        Some(self.bank.motions()[self.selected?].duration())
    }

    pub(super) fn stop(&mut self) -> bool {
        self.active.take().is_some()
    }

    pub(super) fn update(
        &mut self,
        world: &mut World,
        scene: Entity,
        ready: &ReadyPreview,
        skin: &Source,
        playback: &mut Playback,
    ) -> Result<Vec3> {
        let Some(index) = self.selected else {
            return Ok(Vec3::ZERO);
        };
        let start = self
            .active
            .as_ref()
            .is_none_or(|playing| playing.index != index);
        if start {
            world
                .get_mut::<AnimationPlayer>(ready.player)
                .ok_or("Проигрыватель исходного скина недоступен")?
                .stop_all();
            ready.restore_bind(world)?;
            let bindings = self.bank.joints_for(skin)?;
            let (joints, pelvis) = joints(world, scene, &bindings)?;
            self.active = Some(Playing {
                index,
                clip: self.bank.read(index)?,
                joints,
                bindings,
                framing: Framing::new(world, scene, pelvis)?,
            });
        }
        let active = self
            .active
            .as_ref()
            .ok_or("Нет загруженного движения ANP3")?;
        let duration = self.bank.motions()[index].duration();
        playback.advance(duration, start, world.resource::<Time<Real>>().delta_secs());
        if Bone::uses_affine_preview(&active.bindings) {
            let local = active
                .clip
                .evaluate_affine(playback.position, &active.bindings)?
                .into_iter()
                .map(|(index, transform)| (active.joints[index], transform))
                .collect();
            let offset = active.framing.offset_with(world, &local)?;
            affine_scene::queue(world, scene, local);
            return Ok(offset);
        }
        let pose = active.clip.evaluate(playback.position, &active.bindings)?;
        for (index, rotation, translation) in pose {
            let mut transform = world
                .get_mut::<Transform>(active.joints[index])
                .ok_or("Кость выбранного скина недоступна")?;
            transform.rotation = rotation;
            transform.translation = translation;
        }
        active.framing.offset(world)
    }
}

fn motion_name(motion: &Motion) -> Option<&str> {
    Some(motion.aliases.first()?.rsplit_once('/')?.1)
}

fn joints(world: &World, scene: Entity, bones: &[Bone]) -> Result<(Vec<Entity>, Entity)> {
    let mut pending = vec![scene];
    let mut visited = 0;
    let mut names = BTreeMap::new();
    while let Some(entity) = pending.pop() {
        visited += 1;
        if visited > 128 {
            return Err("Превышен размер исходного скелета ANP3".into());
        }
        if let Some(name) = world.get::<Name>(entity)
            && names.insert(name.as_str(), entity).is_some()
        {
            return Err("В исходном скине повторяется имя узла".into());
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    let joints = bones
        .iter()
        .map(|bone| {
            names
                .get(bone.node.as_str())
                .copied()
                .ok_or_else(|| format!("В скине нет исходной кости ANP3 {}", bone.node).into())
        })
        .collect::<Result<Vec<_>>>()?;
    let pelvis = *names
        .get("-Pelvis")
        .ok_or("В исходном скине нет таза для камеры")?;
    Ok((joints, pelvis))
}
