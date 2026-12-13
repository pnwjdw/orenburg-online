//! Exact primary-view readiness for the opt-in foreground-first DX12 startup.

use super::{Probe, compiled_pipelines};
use crate::{
    arena_view::FollowCamera, map_view::StartupSurface,
    renderer_startup::bootstrap::StartupPermission, replication::ClientWorld,
    shader_warmup::ShaderWarmupState,
};
use bevy::{
    camera::{
        NormalizedRenderTarget, RenderTarget,
        visibility::{VisibilitySystems, VisibleEntities},
    },
    diagnostic::FrameCount,
    ecs::{entity::ContainsEntity, system::SystemParam},
    mesh::skinning::SkinnedMesh,
    pbr::SpecializedMaterialPipelineCache,
    prelude::*,
    render::{
        RenderApp,
        camera::ExtractedCamera,
        render_resource::PipelineCache,
        renderer::{RenderGraph, RenderGraphSystems},
        view::{ExtractedView, RetainedViewEntity},
    },
    window::PrimaryWindow,
};
use oren_characters::view::CharacterVisual;
use std::{
    any::TypeId,
    sync::{Arc, Mutex},
};

const REQUIRED_FRAMES: u8 = 3;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Purpose {
    #[default]
    ActorWarmup,
    CityStartup,
}

#[derive(Clone, Default, Resource)]
pub(crate) struct ForegroundReadiness(Arc<Mutex<Option<Request>>>, Purpose);

#[derive(Clone, Copy, Debug)]
pub(crate) struct ReadyStamp {
    pub(crate) camera: Entity,
    pub(crate) size: UVec2,
    pub(crate) generation: u32,
    pub(crate) rendered: u32,
}

impl ReadyStamp {
    pub(crate) fn continues(self, sent: Self) -> bool {
        let distance = self.rendered.wrapping_sub(sent.rendered);
        self.camera == sent.camera
            && self.size == sent.size
            && self.generation == sent.generation
            && distance > 0
            && distance < (1 << 31)
    }
}

struct Request {
    probe: Probe,
    generation: u32,
    main_frame: u32,
    previous_main: Option<u32>,
    last_render: Option<u32>,
}

impl Request {
    fn for_view(camera: Entity, meshes: &[Entity], size: UVec2, main_frame: u32) -> Self {
        Self {
            probe: Probe::new(camera, meshes, Some(size)),
            generation: main_frame,
            main_frame,
            previous_main: None,
            last_render: None,
        }
    }

    fn matches_render(&self, frame: u32) -> bool {
        let main = frame.wrapping_sub(1);
        main == self.main_frame || self.previous_main == Some(main)
    }

    fn accepts(&self, frame: u32) -> bool {
        self.matches_render(frame)
            && self.last_render.is_none_or(|last| {
                let distance = frame.wrapping_sub(last);
                distance != 0 && distance < (1 << 31)
            })
    }

    fn record(&mut self, frame: u32, compiled: usize) {
        if !self.accepts(frame) {
            return;
        }
        if self.last_render != Some(frame.wrapping_sub(1)) {
            self.probe.ready_streak = 0;
        }
        self.last_render = Some(frame);
        self.probe.record(compiled);
    }

    fn ready(&self) -> bool {
        self.last_render
            .is_some_and(|frame| self.matches_render(frame))
            && self.probe.ready_streak >= REQUIRED_FRAMES
    }
}

impl ForegroundReadiness {
    pub(crate) fn ready(&self) -> bool {
        self.0
            .try_lock()
            .ok()
            .is_some_and(|state| state.as_ref().is_some_and(Request::ready))
    }

    pub(crate) fn city_stamp(&self) -> Option<ReadyStamp> {
        if self.1 != Purpose::CityStartup {
            return None;
        }
        let state = self.0.try_lock().ok()?;
        let request = state.as_ref().filter(|request| request.ready())?;
        Some(ReadyStamp {
            camera: request.probe.camera,
            size: request.probe.view_size?,
            generation: request.generation,
            rendered: request.last_render?,
        })
    }

    pub(crate) fn clear(&self) {
        if self.1 == Purpose::CityStartup {
            return;
        }
        if let Ok(mut state) = self.0.lock() {
            *state = None;
        }
    }

    fn request(&self, frame: u32, candidate: Option<(Entity, &[Entity], UVec2)>) {
        let Ok(mut state) = self.0.lock() else {
            return;
        };
        let Some((camera, meshes, size)) = candidate else {
            *state = None;
            return;
        };
        if let Some(request) = state
            .as_mut()
            .filter(|request| request.probe.matches_view(camera, meshes, Some(size)))
        {
            request.previous_main =
                (request.main_frame == frame.wrapping_sub(1)).then_some(request.main_frame);
            request.main_frame = frame;
        } else {
            *state = Some(Request::for_view(camera, meshes, size, frame));
        }
    }
}

type FollowView = (
    Entity,
    &'static Camera,
    &'static RenderTarget,
    &'static VisibleEntities,
);

type SkinnedPartsFilter = (
    With<Mesh3d>,
    With<SkinnedMesh>,
    With<MeshMaterial3d<StandardMaterial>>,
);

#[derive(SystemParam)]
struct MainView<'w, 's> {
    client: Res<'w, ClientWorld>,
    window: Query<'w, 's, Entity, With<PrimaryWindow>>,
    camera: Query<'w, 's, FollowView, With<FollowCamera>>,
    actors: Query<'w, 's, &'static CharacterVisual>,
    parents: Query<'w, 's, &'static Children>,
    parts: Query<'w, 's, &'static InheritedVisibility, SkinnedPartsFilter>,
    city: Query<'w, 's, &'static StartupSurface>,
}

impl MainView<'_, '_> {
    fn visible_parts(&self, purpose: Purpose) -> Option<(Entity, Vec<Entity>, UVec2)> {
        let player = self.client.identity.as_ref()?.entity;
        let window = self.window.single().ok()?;
        let (camera, view, target, visible) = self.camera.single().ok()?;
        if !view.is_active
            || !matches!(
                target.normalize(Some(window)),
                Some(NormalizedRenderTarget::Window(target)) if target.entity() == window
            )
        {
            return None;
        }
        let size = view
            .physical_viewport_size()
            .filter(|size| size.min_element() > 0)?;
        let mut has_local = false;
        let mut parts = Vec::new();
        for actor in &self.actors {
            let Some(model) = actor.active_model() else {
                continue;
            };
            let first_part = parts.len();
            parts.extend(self.parents.iter_descendants(model).filter(|&entity| {
                self.parts
                    .get(entity)
                    .is_ok_and(|visibility| visibility.get())
                    && visible.iter(TypeId::of::<Mesh3d>()).any(|&id| id == entity)
            }));
            has_local |= actor.id() == player && parts.len() > first_part;
        }
        if !has_local {
            return None;
        }
        if purpose == Purpose::CityStartup
            && !append_city_surfaces(
                &mut parts,
                visible
                    .iter(TypeId::of::<Mesh3d>())
                    .filter_map(|&entity| self.city.get(entity).ok().map(|&kind| (entity, kind))),
            )
        {
            return None;
        }
        parts.sort_unstable();
        parts.dedup();
        Some((camera, parts, size))
    }
}

fn append_city_surfaces(
    parts: &mut Vec<Entity>,
    visible: impl IntoIterator<Item = (Entity, StartupSurface)>,
) -> bool {
    let mut ground = false;
    let mut road = false;
    for (entity, kind) in visible {
        match kind {
            StartupSurface::Ground => ground = true,
            StartupSurface::Road => road = true,
            StartupSurface::Building | StartupSurface::Window => {}
            StartupSurface::Other => continue,
        }
        parts.push(entity);
    }
    ground && road
}

fn track(
    readiness: Res<ForegroundReadiness>,
    warmup: Res<ShaderWarmupState>,
    frame: Res<FrameCount>,
    view: MainView,
    permission: Option<Res<StartupPermission>>,
) {
    if readiness.1 == Purpose::ActorWarmup && warmup.done() {
        return;
    }
    if readiness.1 == Purpose::CityStartup && permission.is_some_and(|value| value.enabled()) {
        readiness.request(frame.0, None);
        return;
    }
    let candidate = view.visible_parts(readiness.1);
    readiness.request(
        frame.0,
        candidate
            .as_ref()
            .map(|(camera, meshes, size)| (*camera, meshes.as_slice(), *size)),
    );
}

fn observe(
    readiness: Res<ForegroundReadiness>,
    frame: Res<FrameCount>,
    cameras: Query<(&ExtractedView, &ExtractedCamera)>,
    materials: Res<SpecializedMaterialPipelineCache>,
    pipelines: Res<PipelineCache>,
) {
    let Ok(mut state) = readiness.0.try_lock() else {
        return;
    };
    let Some(request) = state.as_mut().filter(|request| request.accepts(frame.0)) else {
        return;
    };
    let probe = &request.probe;
    let expected = RetainedViewEntity::new(probe.camera.into(), None, 0);
    let exact = cameras.iter().any(|(view, camera)| {
        view.retained_view_entity == expected && camera.physical_viewport_size == probe.view_size
    });
    let compiled = if exact {
        compiled_pipelines(probe, &materials, &pipelines)
    } else {
        0
    };
    request.record(frame.0, compiled);
}

pub(crate) fn install(app: &mut App) -> Result<(), &'static str> {
    install_for(app, Purpose::ActorWarmup)
}

pub(crate) fn install_city(app: &mut App) -> Result<(), &'static str> {
    install_for(app, Purpose::CityStartup)
}

fn install_for(app: &mut App, purpose: Purpose) -> Result<(), &'static str> {
    let readiness = ForegroundReadiness(Arc::new(Mutex::new(None)), purpose);
    let render = app
        .get_sub_app_mut(RenderApp)
        .ok_or("Нет мира рендера для прогрева действующих персонажей")?;
    render
        .insert_resource(readiness.clone())
        .add_systems(RenderGraph, observe.in_set(RenderGraphSystems::Finish));
    app.insert_resource(readiness)
        .add_systems(PostUpdate, track.after(VisibilitySystems::CheckVisibility));
    Ok(())
}
