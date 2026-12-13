use super::{Clip, Result};
use bevy::{
    animation::{AnimatedBy, AnimationTargetId, RepeatAnimation, graph::AnimationNodeType},
    prelude::*,
};
use oren_characters::{animation::library::PlaybackPolicy, view::AnimationPreview};
use std::collections::BTreeMap;

const MAX_TARGETS: usize = 512;

fn belongs_to(world: &World, mut entity: Entity, owner: Entity) -> bool {
    for _ in 0..MAX_TARGETS {
        let Some(parent) = world.get::<ChildOf>(entity) else {
            return false;
        };
        entity = parent.parent();
        if entity == owner {
            return true;
        }
    }
    false
}

#[derive(Component)]
struct Lease;

struct Seed {
    target: AnimationTargetId,
    transform: Transform,
}

pub(super) struct Session {
    pub owner: Entity,
    model: Entity,
    graph_handle: Handle<AnimationGraph>,
    graph: AnimationGraph,
    player: AnimationPlayer,
    transitions: Option<AnimationTransitions>,
    targets: BTreeMap<Entity, Seed>,
    pub clip: Clip,
}

fn same_graph(a: &AnimationGraph, b: &AnimationGraph) -> bool {
    a.root == b.root
        && a.mask_groups == b.mask_groups
        && a.graph.node_count() == b.graph.node_count()
        && a.graph.edge_count() == b.graph.edge_count()
        && a.graph.node_indices().all(|index| {
            let Some(x) = a.graph.node_weight(index) else {
                return false;
            };
            let Some(y) = b.graph.node_weight(index) else {
                return false;
            };
            x.mask == y.mask
                && x.weight.to_bits() == y.weight.to_bits()
                && match (&x.node_type, &y.node_type) {
                    (AnimationNodeType::Clip(x), AnimationNodeType::Clip(y)) => x.id() == y.id(),
                    (AnimationNodeType::Blend, AnimationNodeType::Blend)
                    | (AnimationNodeType::Add, AnimationNodeType::Add) => true,
                    _ => false,
                }
        })
        && a.graph
            .edge_indices()
            .all(|index| a.graph.edge_endpoints(index) == b.graph.edge_endpoints(index))
}

pub(super) fn validate_clip(world: &World, owner: Entity, clip: &Clip) -> Result {
    let handle = world
        .get::<AnimationGraphHandle>(owner)
        .ok_or("Нет графа персонажа")?;
    let graph = world
        .get_resource::<Assets<AnimationGraph>>()
        .and_then(|graphs| graphs.get(&handle.0))
        .ok_or("Граф не загружен")?;
    let leaf = graph
        .graph
        .node_weight(clip.node)
        .ok_or("Нет узла анимации")?;
    let root = graph
        .graph
        .node_weight(graph.root)
        .ok_or("Нет корня графа")?;
    if !matches!(&leaf.node_type, AnimationNodeType::Clip(handle) if handle.id() == clip.handle.id())
        || leaf.mask != 0
        || leaf.weight != 1.0
        || root.mask != 0
        || root.weight != 1.0
        || !matches!(root.node_type, AnimationNodeType::Blend)
        || graph.graph.find_edge(graph.root, clip.node).is_none()
    {
        return Err("Узел не соответствует полному исходному клипу".into());
    }
    let loaded = world
        .get_resource::<Assets<AnimationClip>>()
        .and_then(|clips| clips.get(&clip.handle))
        .ok_or("Клип не загружен")?;
    if !clip.duration.is_finite()
        || clip.duration < 0.0
        || clip.duration.to_bits() != loaded.duration().to_bits()
        || (clip.duration == 0.0 && clip.policy != PlaybackPolicy::Pose)
    {
        return Err("Изменилась длительность клипа".into());
    }
    Ok(())
}

impl Session {
    pub fn begin(world: &mut World, owner: Entity, model: Entity, clip: &Clip) -> Result<Self> {
        if world.get::<AnimationPreview>(owner).is_some() || world.get::<Lease>(owner).is_some() {
            return Err("Персонаж уже занят другим предпросмотром".into());
        }
        if world.get_entity(model).is_err() {
            return Err("Нет видимой модели".into());
        }
        if world.get::<ChildOf>(model).map(ChildOf::parent) != Some(owner) {
            return Err("Модель не принадлежит выбранному персонажу".into());
        }
        validate_clip(world, owner, clip)?;
        let graph_handle = world
            .get::<AnimationGraphHandle>(owner)
            .ok_or("Нет графа")?
            .0
            .clone();
        let graph = world
            .resource::<Assets<AnimationGraph>>()
            .get(&graph_handle)
            .ok_or("Нет графа")?
            .clone();
        let player = world
            .get::<AnimationPlayer>(owner)
            .ok_or("Нет проигрывателя")?
            .clone();
        let transitions = world.get::<AnimationTransitions>(owner).cloned();
        let mut session = Self {
            owner,
            model,
            graph_handle,
            graph,
            player,
            transitions,
            targets: BTreeMap::new(),
            clip: clip.clone(),
        };
        session.capture_targets(world)?;
        if session.targets.is_empty() {
            return Err("Модель ещё не привязана к анимации".into());
        }
        world
            .entity_mut(owner)
            .insert((AnimationPreview, Lease))
            .remove::<AnimationTransitions>();
        // All fallible validation preceded ownership acquisition.
        if let Err(error) = session.select(world, clip) {
            session.restore(world);
            return Err(error);
        }
        Ok(session)
    }

    pub fn validate(&self, world: &World, model: Entity) -> Result {
        if world.get::<Lease>(self.owner).is_none()
            || world.get::<AnimationPreview>(self.owner).is_none()
        {
            return Err("Предпросмотр потерял владение персонажем".into());
        }
        if model != self.model
            || world.get_entity(self.model).is_err()
            || world.get::<ChildOf>(model).map(ChildOf::parent) != Some(self.owner)
        {
            return Err("Модель сменилась; предпросмотр остановлен".into());
        }
        if !self.graph_matches(world) {
            return Err("Граф сменился; предпросмотр остановлен".into());
        }
        validate_clip(world, self.owner, &self.clip)
    }

    fn graph_matches(&self, world: &World) -> bool {
        world
            .get::<AnimationGraphHandle>(self.owner)
            .is_some_and(|handle| handle.0.id() == self.graph_handle.id())
            && world
                .get_resource::<Assets<AnimationGraph>>()
                .and_then(|graphs| graphs.get(&self.graph_handle))
                .is_some_and(|graph| same_graph(graph, &self.graph))
    }

    pub fn capture_targets(&mut self, world: &mut World) -> Result {
        let mut query = world.query::<(Entity, &AnimatedBy, &AnimationTargetId, &Transform)>();
        let samples: Vec<_> = query
            .iter(world)
            .filter(|(_, by, _, _)| by.0 == self.owner)
            .map(|(entity, _, target, transform)| (entity, *target, *transform))
            .collect();
        self.targets
            .retain(|entity, _| world.get_entity(*entity).is_ok());
        if samples.len() > MAX_TARGETS
            || self.targets.len()
                + samples
                    .iter()
                    .filter(|(e, _, _)| !self.targets.contains_key(e))
                    .count()
                > MAX_TARGETS
        {
            return Err("Слишком много костей предпросмотра".into());
        }
        for (entity, target, transform) in samples {
            if !belongs_to(world, entity, self.owner) {
                return Err("Анимационная цель не принадлежит персонажу".into());
            }
            if !transform.translation.is_finite()
                || !transform.scale.is_finite()
                || !transform.rotation.is_finite()
            {
                return Err("Неконечная исходная поза".into());
            }
            self.targets
                .entry(entity)
                .or_insert(Seed { target, transform });
        }
        Ok(())
    }

    pub fn select(&mut self, world: &mut World, clip: &Clip) -> Result {
        validate_clip(world, self.owner, clip)?;
        if !self.graph_matches(world) {
            return Err("Граф сменился до выбора клипа".into());
        }
        // A sparse next clip starts from the captured real pose, not properties
        // left behind by whichever previous preview happened to author them.
        self.restore_targets(world);
        let mut player = world
            .get_mut::<AnimationPlayer>(self.owner)
            .ok_or("Нет проигрывателя")?;
        player.stop_all();
        let active = player.start(clip.node);
        active
            .set_speed(1.0)
            .set_weight(1.0)
            .set_repeat(if clip.policy == PlaybackPolicy::Loop {
                RepeatAnimation::Forever
            } else {
                RepeatAnimation::Never
            });
        if clip.policy == PlaybackPolicy::Pose {
            active.pause();
        }
        self.clip = clip.clone();
        Ok(())
    }

    pub fn control(
        &self,
        world: &mut World,
        paused: Option<bool>,
        seek: Option<f32>,
        repeat: Option<bool>,
    ) -> Result {
        if seek
            .is_some_and(|value| !value.is_finite() || !(0.0..=self.clip.duration).contains(&value))
        {
            return Err("Позиция за пределами исходного клипа".into());
        }
        if self.clip.policy == PlaybackPolicy::Pose
            && (repeat == Some(true) || paused == Some(false))
        {
            return Err("Статическая поза не имеет воспроизведения или повтора".into());
        }
        let mut player = world
            .get_mut::<AnimationPlayer>(self.owner)
            .ok_or("Нет проигрывателя")?;
        let active = player
            .animation_mut(self.clip.node)
            .ok_or("Клип уже не активен")?;
        if let Some(repeat) = repeat {
            active.set_repeat(if repeat {
                RepeatAnimation::Forever
            } else {
                RepeatAnimation::Never
            });
        }
        if let Some(paused) = paused {
            if paused {
                active.pause();
            } else {
                if active.is_finished() {
                    active.replay();
                }
                active.resume();
            }
        }
        if let Some(seek) = seek {
            active.set_seek_time(seek).pause();
        }
        Ok(())
    }

    pub fn restore(self, world: &mut World) {
        // A dead/replaced entity or removed private lease never grants ownership of another actor.
        if world.get::<Lease>(self.owner).is_none() {
            return;
        }
        let compatible = self.graph_matches(world);
        self.restore_targets(world);
        let mut owner = world.entity_mut(self.owner);
        owner.remove::<(AnimationPreview, Lease, AnimationTransitions)>();
        if compatible {
            owner.insert(self.player);
            if let Some(transitions) = self.transitions {
                owner.insert(transitions);
            }
        } else {
            // Old node indices are meaningless in the replacement graph. The next
            // normal CharacterViewStep rebuilds its nodes from current playback state.
            owner.insert(AnimationPlayer::default());
        }
    }

    fn restore_targets(&self, world: &mut World) {
        for (&entity, seed) in &self.targets {
            if belongs_to(world, entity, self.owner)
                && world
                    .get::<AnimatedBy>(entity)
                    .is_some_and(|by| by.0 == self.owner)
                && world.get::<AnimationTargetId>(entity) == Some(&seed.target)
                && let Some(mut transform) = world.get_mut::<Transform>(entity)
            {
                *transform = seed.transform;
            }
        }
    }
}
