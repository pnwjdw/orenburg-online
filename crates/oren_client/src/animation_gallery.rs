//! Local authored-animation browser. The shell owns modal input routing and
//! calls `open` only for its local CharacterVisual owner. No RPC, snapshot,
//! physics transform, CharacterPlayback state or asset is changed here.

mod gestures;
mod session;
mod ui;

pub(crate) use gestures::GestureRequest;

use bevy::{animation::graph::AnimationNodeIndex, prelude::*};
use oren_characters::{
    animation::{Layer, library::PlaybackPolicy},
    view::{CharacterAssets, CharacterRawPoseStep, CharacterViewStep, CharacterVisual},
};

type Result<T = ()> = std::result::Result<T, String>;

#[derive(Clone)]
struct Clip {
    name: String,
    node: AnimationNodeIndex,
    handle: Handle<AnimationClip>,
    duration: f32,
    policy: PlaybackPolicy,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Loop,
    OneShot,
    Pose,
}

impl Filter {
    fn accepts(self, policy: PlaybackPolicy) -> bool {
        self == Self::All
            || matches!(
                (self, policy),
                (Self::Loop, PlaybackPolicy::Loop)
                    | (Self::OneShot, PlaybackPolicy::OneShot)
                    | (Self::Pose, PlaybackPolicy::Pose)
            )
    }
}

#[derive(Default)]
struct Request {
    clip: Option<String>,
    paused: Option<bool>,
    seek: Option<f32>,
    repeat: Option<bool>,
}

#[derive(Resource, Default)]
pub(crate) struct Gallery {
    open: bool,
    owner: Option<Entity>,
    clips: Vec<Clip>,
    selected: Option<String>,
    filter: Filter,
    search: String,
    session: Option<session::Session>,
    request: Request,
    position: f32,
    paused: bool,
    repeat: bool,
    error: Option<String>,
}

impl Gallery {
    /// The shell must freeze gameplay input while `is_open`, as for its other editors.
    pub(crate) fn open(&mut self, local_owner: Entity) {
        self.owner = Some(local_owner);
        self.open = true;
        self.error = None;
    }

    /// Requests restore before the next CharacterViewStep; never sends a server command.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.request = Request::default();
    }
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }
}

/// Install after the normal character and animation plugins. Use `Gallery::draw`
/// from the shell's existing ImGui pass; no second UI or keyboard path is installed.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<Gallery>()
        .add_systems(
            Update,
            gestures::drive
                .after(oren_characters::view::CharacterSurfaceStep)
                .before(tick)
                .run_if(resource_exists::<crate::replication::ClientWorld>)
                .run_if(resource_exists::<crate::client_input::InputRuntime>),
        )
        .add_systems(Update, tick.before(CharacterViewStep))
        .add_systems(
            PostUpdate,
            prepare
                .before(bevy::animation::advance_animations)
                .before(bevy::animation::animate_targets),
        )
        .add_systems(PostUpdate, observe.in_set(CharacterRawPoseStep))
        .add_systems(Last, on_exit);
}

fn current_model(world: &World, owner: Entity) -> Result<Entity> {
    world
        .get::<CharacterVisual>(owner)
        .ok_or("Персонаж больше недоступен")?
        .active_model()
        .ok_or_else(|| "Модель персонажа ещё не загружена".into())
}

fn library(world: &World, owner: Entity) -> Result<Vec<Clip>> {
    let assets = world
        .get_resource::<CharacterAssets>()
        .ok_or("Нет библиотеки анимаций")?;
    if let Some(error) = assets.failure() {
        return Err(error.to_owned());
    }
    if !assets.ready() {
        return Err("Библиотека анимаций ещё не готова".into());
    }
    let mut clips = Vec::new();
    for name in assets.clip_names() {
        let source_node = assets
            .layer_node(name, Layer::Head)
            .ok_or("Нет исходного клипа слоя")?;
        let source = assets
            .node_source(source_node)
            .ok_or("Нет проверенного происхождения клипа")?;
        if source.clip != name || source.directional.is_some() {
            return Err("Подменён исходный клип библиотеки".into());
        }
        let clip = Clip {
            name: name.to_owned(),
            node: assets.clip_node(name).ok_or("Нет узла клипа")?,
            handle: source.clip_handle.clone(),
            duration: assets.clip_duration(name).ok_or("Нет длительности клипа")?,
            policy: assets.clip_policy(name).ok_or("Нет режима клипа")?,
        };
        session::validate_clip(world, owner, &clip)?;
        clips.push(clip);
    }
    if clips.is_empty() {
        return Err("Библиотека анимаций пуста".into());
    }
    Ok(clips)
}

fn stop(world: &mut World, gallery: &mut Gallery) {
    if let Some(session) = gallery.session.take() {
        session.restore(world);
    }
    gallery.request = Request::default();
}

fn failed(world: &mut World, gallery: &mut Gallery, error: String) {
    stop(world, gallery);
    gallery.error = Some(error);
}

fn tick(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        if !gallery.open {
            stop(world, &mut gallery);
            return;
        }
        if gallery.error.is_some() {
            return;
        }
        if let Err(error) = advance(world, &mut gallery) {
            failed(world, &mut gallery, error);
        }
    });
}

fn advance(world: &mut World, gallery: &mut Gallery) -> Result {
    let owner = gallery.owner.ok_or("Не выбран персонаж")?;
    if gallery.session.as_ref().is_some_and(|s| s.owner != owner) {
        stop(world, gallery);
    }
    let model = current_model(world, owner)?;
    if let Some(session) = &gallery.session {
        session.validate(world, model)?;
    }
    if gallery.session.is_none() {
        gallery.clips = library(world, owner)?;
        let clip = gallery
            .selected
            .as_ref()
            .and_then(|name| gallery.clips.iter().find(|clip| &clip.name == name))
            .or_else(|| gallery.clips.iter().find(|clip| clip.name == "Idle_Loop"))
            .or_else(|| gallery.clips.first())
            .ok_or("Нет клипа для просмотра")?
            .clone();
        gallery.session = Some(session::Session::begin(world, owner, model, &clip)?);
        gallery.selected = Some(clip.name);
    }
    let request = std::mem::take(&mut gallery.request);
    let session = gallery
        .session
        .as_mut()
        .ok_or("Нет состояния предпросмотра")?;
    if let Some(name) = request.clip {
        let clip = gallery
            .clips
            .iter()
            .find(|clip| clip.name == name)
            .ok_or("Нет такого клипа")?;
        session.select(world, clip)?;
        gallery.selected = Some(name);
    }
    session.control(world, request.paused, request.seek, request.repeat)?;
    read_status(world, gallery)
}

fn read_status(world: &World, gallery: &mut Gallery) -> Result {
    let session = gallery.session.as_ref().ok_or("Нет предпросмотра")?;
    let player = world
        .get::<AnimationPlayer>(session.owner)
        .ok_or("Исчез проигрыватель")?;
    let active = player
        .animation(session.clip.node)
        .ok_or("Остановлен клип предпросмотра")?;
    gallery.position = active.seek_time();
    gallery.paused = active.is_paused() || active.is_finished();
    gallery.repeat = active.repeat_mode() == bevy::animation::RepeatAnimation::Forever;
    Ok(())
}

// SpawnScene runs before PostUpdate. Pending model targets are therefore saved
// after binding, but before their FIRST preview curve evaluation, not as invented binds.
fn prepare(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        let result = gallery.session.as_mut().map(|s| {
            s.validate(world, current_model(world, s.owner)?)?;
            s.capture_targets(world)
        });
        if let Some(Err(error)) = result {
            failed(world, &mut gallery, error);
        }
    });
}

// CharacterRawPoseStep is after reveal_models: a replacement cannot silently
// inherit this gallery's lease even if it became active during PostUpdate.
fn observe(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        if let Some(session) = &gallery.session {
            let result = current_model(world, session.owner)
                .and_then(|model| session.validate(world, model));
            if let Err(error) = result {
                failed(world, &mut gallery, error);
            } else if let Err(error) = read_status(world, &mut gallery) {
                failed(world, &mut gallery, error);
            }
        }
    });
}

fn on_exit(world: &mut World) {
    if world
        .get_resource::<bevy::ecs::message::Messages<AppExit>>()
        .is_some_and(|events| !events.is_empty())
    {
        world.resource_scope(|world, mut gallery: Mut<Gallery>| {
            gallery.close();
            stop(world, &mut gallery);
        });
    }
}
