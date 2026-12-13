pub(crate) mod foreground;

use crate::arena_view::{ArenaMesh, FollowCamera};
use bevy::{
    camera::{
        NormalizedRenderTarget, RenderTarget,
        visibility::{VisibilitySystems, VisibleEntities},
    },
    ecs::entity::ContainsEntity,
    pbr::SpecializedMaterialPipelineCache,
    prelude::{
        App, Camera, Entity, IntoScheduleConfigs, Mesh3d, Name, PostUpdate, Query, Res, Resource,
        UVec2, With,
    },
    render::{
        Render, RenderApp, RenderSystems, render_resource::PipelineCache, sync_world::MainEntity,
        view::RetainedViewEntity,
    },
    window::PrimaryWindow,
};
use std::{
    any::TypeId,
    sync::{Arc, Mutex},
};

#[derive(Resource, Clone, Default)]
pub(super) struct Readiness(Arc<Mutex<Option<Probe>>>);

#[derive(Resource, Clone, Default)]
pub(crate) struct ArenaReadiness {
    probes: Readiness,
}

struct Probe {
    camera: Entity,
    meshes: Vec<Entity>,
    view_size: Option<UVec2>,
    compiled: usize,
    rendered: u64,
    ready_streak: u8,
}

impl Probe {
    fn new(camera: Entity, meshes: &[Entity], view_size: Option<UVec2>) -> Self {
        Self {
            camera,
            meshes: meshes.to_vec(),
            view_size,
            compiled: 0,
            rendered: 0,
            ready_streak: 0,
        }
    }

    fn matches_view(&self, camera: Entity, meshes: &[Entity], view_size: Option<UVec2>) -> bool {
        self.camera == camera && self.meshes == meshes && self.view_size == view_size
    }

    fn record(&mut self, compiled: usize) {
        self.rendered = self.rendered.wrapping_add(1);
        self.compiled = compiled;
        self.ready_streak = if !self.meshes.is_empty() && compiled == self.meshes.len() {
            self.ready_streak.saturating_add(1)
        } else {
            0
        };
    }
}

const ARENA_SURFACES: [&str; 14] = [
    "floor",
    "wall",
    "curb",
    "jump_box",
    "ramp_30",
    "stair_1",
    "stair_2",
    "stair_3",
    "crawl_roof",
    "ramp_60",
    "north_edge",
    "south_edge",
    "west_edge",
    "east_edge",
];

pub(super) fn install(app: &mut App) -> Result<(), &'static str> {
    let readiness = Readiness::default();
    let render = app
        .get_sub_app_mut(RenderApp)
        .ok_or("Нет мира рендера для съёмки моделей")?;
    render
        .insert_resource(readiness.clone())
        .add_systems(Render, observe.in_set(RenderSystems::Prepare));
    app.insert_resource(readiness);
    Ok(())
}

pub(crate) fn install_arena(app: &mut App) -> Result<(), &'static str> {
    let readiness = ArenaReadiness::default();
    let render = app
        .get_sub_app_mut(RenderApp)
        .ok_or("Нет мира рендера для съёмки площадки")?;
    render
        .insert_resource(readiness.clone())
        .add_systems(Render, observe_arena.in_set(RenderSystems::Prepare));
    app.insert_resource(readiness).add_systems(
        PostUpdate,
        track_arena_view.after(VisibilitySystems::CheckVisibility),
    );
    Ok(())
}

impl Readiness {
    pub(super) fn can_capture(&self, camera: Entity, meshes: &[Entity]) -> bool {
        self.ready_frame(camera, meshes).is_some()
    }

    pub(crate) fn city_visible(
        &self,
        camera: Entity,
        anchor: Entity,
        canopy: Option<Entity>,
    ) -> bool {
        let targets = [anchor, canopy.unwrap_or(anchor)];
        let targets = &targets[..1 + usize::from(canopy.is_some())];
        self.can_capture(camera, targets)
            && self.0.lock().ok().is_some_and(|state| {
                state.as_ref().is_some_and(|probe| {
                    probe.matches_view(camera, targets, None) && probe.ready_streak >= 3
                })
            })
    }

    pub(crate) fn clear_city(&self) {
        let _ = self.configure(None);
    }

    /// Render-world observations since this exact view and ordered mesh set was requested.
    pub(super) fn ready_frame(&self, camera: Entity, meshes: &[Entity]) -> Option<u64> {
        self.configure(Some((camera, meshes, None)))
    }

    fn configure(&self, request: Option<(Entity, &[Entity], Option<UVec2>)>) -> Option<u64> {
        let mut state = self.0.lock().ok()?;
        let Some((camera, meshes, view_size)) = request else {
            *state = None;
            return None;
        };
        if let Some(probe) = state
            .as_ref()
            .filter(|probe| probe.matches_view(camera, meshes, view_size))
        {
            return (!meshes.is_empty() && probe.compiled == meshes.len())
                .then_some(probe.rendered);
        }
        *state = Some(Probe::new(camera, meshes, view_size));
        None
    }
}

impl ArenaReadiness {
    pub(crate) fn ready(&self) -> bool {
        self.probes
            .0
            .lock()
            .ok()
            .is_some_and(|state| state.as_ref().is_some_and(|probe| probe.ready_streak >= 3))
    }
}

fn track_arena_view(
    primary: Query<Entity, With<PrimaryWindow>>,
    cameras: Query<(Entity, &Camera, &RenderTarget, &VisibleEntities), With<FollowCamera>>,
    arena: Query<&Name, With<ArenaMesh>>,
    readiness: Res<ArenaReadiness>,
) {
    let current = (|| {
        let primary = primary.single().ok()?;
        let (entity, camera, target, visible) = cameras.single().ok()?;
        if !camera.is_active
            || !matches!(
                target.normalize(Some(primary)),
                Some(NormalizedRenderTarget::Window(window)) if window.entity() == primary
            )
        {
            return None;
        }
        let size = camera
            .physical_viewport_size()
            .filter(|size| size.min_element() > 0)?;
        let meshes = arena_anchors(
            visible
                .iter(TypeId::of::<Mesh3d>())
                .filter_map(|&entity| arena.get(entity).ok().map(|name| (name.as_str(), entity))),
        )?;
        Some((entity, meshes, size))
    })();
    readiness.probes.configure(
        current
            .as_ref()
            .map(|(camera, meshes, size)| (*camera, meshes.as_slice(), Some(*size))),
    );
}

fn arena_anchors<'a>(visible: impl IntoIterator<Item = (&'a str, Entity)>) -> Option<[Entity; 2]> {
    let mut known = [None; ARENA_SURFACES.len()];
    for (name, entity) in visible {
        if let Some(order) = ARENA_SURFACES
            .iter()
            .position(|candidate| *candidate == name)
        {
            known[order] = Some(entity);
        }
    }
    Some([known[0]?, known[1..].iter().copied().flatten().next()?])
}

fn observe(
    readiness: Res<Readiness>,
    materials: Res<SpecializedMaterialPipelineCache>,
    pipelines: Res<PipelineCache>,
) {
    observe_probe(&readiness, &materials, &pipelines);
}

fn observe_arena(
    readiness: Res<ArenaReadiness>,
    materials: Res<SpecializedMaterialPipelineCache>,
    pipelines: Res<PipelineCache>,
) {
    observe_probe(&readiness.probes, &materials, &pipelines);
}

fn observe_probe(
    readiness: &Readiness,
    materials: &SpecializedMaterialPipelineCache,
    pipelines: &PipelineCache,
) {
    let Ok(mut state) = readiness.0.lock() else {
        return;
    };
    let Some(probe) = state.as_mut() else { return };
    probe.record(compiled_pipelines(probe, materials, pipelines));
}

fn compiled_pipelines(
    probe: &Probe,
    materials: &SpecializedMaterialPipelineCache,
    pipelines: &PipelineCache,
) -> usize {
    let view = RetainedViewEntity::new(probe.camera.into(), None, 0);
    materials.get(&view).map_or(0, |cached| {
        probe
            .meshes
            .iter()
            .filter(|&&entity| {
                cached
                    .get(&MainEntity::from(entity))
                    .is_some_and(|&id| pipelines.get_render_pipeline(id).is_some())
            })
            .count()
    })
}
