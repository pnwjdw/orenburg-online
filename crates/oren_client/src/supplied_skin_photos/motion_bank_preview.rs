//! Playback controls for the archived source movements.

use super::{
    ReadyPreview, Result,
    motion_bank_reader::{Bank, Clip},
    motion_bank_retarget::{Retarget, TargetJoint},
};
use bevy::{math::Affine3A, prelude::*};
use std::{collections::BTreeMap, path::Path};

const BAKED: [&str; 3] = ["ped/CAR_sit", "ped/CAR_getin_LHS", "ped/CAR_getout_LHS"];

pub(super) struct Library {
    bank: Bank,
    selected: Option<usize>,
    playing: Option<Playing>,
}

struct Playing {
    index: usize,
    clip: Clip,
    retarget: Retarget,
    entities: Vec<Entity>,
    framing: Framing,
}

pub(super) struct Framing {
    scene: Entity,
    pelvis: Entity,
    rest: Vec3,
}

impl Framing {
    pub(super) fn new(world: &World, scene: Entity, pelvis: Entity) -> Result<Self> {
        let rest = Self::position(world, scene, pelvis, None)?;
        Ok(Self {
            scene,
            pelvis,
            rest,
        })
    }

    pub(super) fn offset(&self, world: &World) -> Result<Vec3> {
        Ok(Self::position(world, self.scene, self.pelvis, None)? - self.rest)
    }

    pub(super) fn offset_with(
        &self,
        world: &World,
        local: &BTreeMap<Entity, Affine3A>,
    ) -> Result<Vec3> {
        Ok(Self::position(world, self.scene, self.pelvis, Some(local))? - self.rest)
    }

    fn position(
        world: &World,
        scene: Entity,
        mut entity: Entity,
        overrides: Option<&BTreeMap<Entity, Affine3A>>,
    ) -> Result<Vec3> {
        let mut position = Vec3::ZERO;
        for _ in 0..128 {
            let local = match overrides.and_then(|poses| poses.get(&entity)) {
                Some(&affine) => affine,
                None => world
                    .get::<Transform>(entity)
                    .ok_or("Поза узла для камеры недоступна")?
                    .compute_affine(),
            };
            position = local.transform_point3(position);
            if entity == scene && position.is_finite() {
                return Ok(position);
            }
            entity = world
                .get::<ChildOf>(entity)
                .ok_or("Кость для камеры вне исходного скина")?
                .parent();
        }
        Err("Некорректное дерево для камеры скина".into())
    }
}

#[derive(Default)]
pub(super) struct Playback {
    pub paused: bool,
    pub repeat: bool,
    pub position: f32,
    pub seek: Option<f32>,
}

impl Playback {
    pub(super) fn advance(&mut self, duration: f32, start: bool, dt: f32) {
        if let Some(seek) = self.seek.take() {
            self.position = seek.clamp(0.0, duration);
        } else if !self.paused && !start && duration > 0.0 {
            if self.position >= duration {
                self.position = 0.0;
            }
            let elapsed = self.position + dt;
            if self.repeat {
                self.position = elapsed.rem_euclid(duration);
            } else {
                self.position = elapsed.min(duration);
                self.paused = self.position >= duration;
            }
        }
    }
}

impl Library {
    pub(super) fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            bank: Bank::open(root)?,
            selected: None,
            playing: None,
        })
    }

    pub(super) fn entries(&self, skip_baked: bool) -> impl Iterator<Item = (usize, &str)> {
        self.bank
            .motions()
            .iter()
            .enumerate()
            .filter_map(move |(index, motion)| {
                let duplicate = skip_baked
                    && motion
                        .names
                        .iter()
                        .any(|name| BAKED.contains(&name.as_str()));
                (!duplicate).then(|| (index, motion.names[0].as_str()))
            })
    }

    pub(super) fn additional_names(&self, index: usize) -> impl Iterator<Item = &str> {
        self.bank.motions()[index]
            .names
            .iter()
            .skip(1)
            .filter_map(|path| path.rsplit('/').next())
    }

    pub(super) fn baked_names(&self, title: &str) -> impl Iterator<Item = &str> {
        let motion = BAKED
            .iter()
            .find(|path| path.rsplit_once('/').is_some_and(|(_, name)| name == title))
            .and_then(|baked| {
                self.bank
                    .motions()
                    .iter()
                    .find(|motion| motion.names.iter().any(|name| name.as_str() == *baked))
            });
        motion
            .into_iter()
            .flat_map(|motion| motion.names.iter())
            .filter_map(|path| path.rsplit('/').next())
    }

    pub(super) fn select(&mut self, index: usize) -> bool {
        self.selected = Some(index);
        self.bank.motions()[index].looped
    }

    pub(super) fn duration(&self) -> Option<f32> {
        Some(self.bank.motions()[self.selected?].duration())
    }

    pub(super) fn stop(&mut self) -> bool {
        self.playing.take().is_some()
    }

    pub(super) fn update(
        &mut self,
        world: &mut World,
        ready: &ReadyPreview,
        scene: Entity,
        input: &mut Playback,
    ) -> Result<Vec3> {
        let Some(index) = self.selected else {
            return Ok(Vec3::ZERO);
        };
        let mut start = false;
        if self
            .playing
            .as_ref()
            .is_none_or(|playing| playing.index != index)
        {
            world
                .get_mut::<AnimationPlayer>(ready.player)
                .ok_or("Проигрыватель скина недоступен")?
                .stop_all();
            ready.restore_bind(world)?;
            let (retarget, entities, pelvis) = target_rig(world, scene, self.bank.joints())?;
            self.playing = Some(Playing {
                index,
                clip: self.bank.read(index)?,
                retarget,
                entities,
                framing: Framing::new(world, scene, pelvis)?,
            });
            start = true;
        }
        let Some(playing) = &self.playing else {
            return Err("Движение не загружено".into());
        };
        let duration = self.bank.motions()[index].duration();
        input.advance(duration, start, world.resource::<Time<Real>>().delta_secs());
        let pose = playing
            .retarget
            .sample(&playing.clip, input.position)
            .ok_or("Некорректное время исходного движения")?;
        for (joint, pose) in pose {
            let mut transform = world
                .get_mut::<Transform>(playing.entities[joint])
                .ok_or("Кость скина недоступна")?;
            transform.translation = pose.position;
            transform.rotation = pose.rotation;
        }
        playing.framing.offset(world)
    }
}

fn target_rig(
    world: &World,
    root: Entity,
    source: &[super::motion_bank_reader::Joint; super::motion_bank_reader::JOINTS],
) -> Result<(Retarget, Vec<Entity>, Entity)> {
    let mut entities = Vec::new();
    let mut nodes = Vec::<TargetJoint>::new();
    let mut pending = vec![(root, None)];
    let mut pelvis = None;
    while let Some((entity, parent)) = pending.pop() {
        let (name, affine) = if let Some(parent_index) = parent {
            let parent: &TargetJoint = &nodes[parent_index];
            let local = world
                .get::<Transform>(entity)
                .ok_or("Нет локальной позы узла скина")?;
            let name = world.get::<Name>(entity).map_or("", Name::as_str);
            (name, parent.world * local.compute_affine())
        } else {
            ("", Affine3A::IDENTITY)
        };
        let index = nodes.len();
        if name == "-Pelvis" {
            pelvis = Some(entity);
        }
        nodes.push(TargetJoint {
            name,
            parent,
            world: affine,
        });
        entities.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter().map(|child| (child, Some(index))));
        }
        if nodes.len() > 128 {
            return Err("Превышен размер дерева исходного скина".into());
        }
    }
    Ok((
        Retarget::new(source, &nodes)?,
        entities,
        pelvis.ok_or("Нет исходной кости таза для камеры")?,
    ))
}
