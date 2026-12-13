//! One-shot native progress panel for ordinary city starts.
//! It observes the same player and resident map tile as gameplay, without
//! grabbing the cursor, opening a second window or delaying the simulation.

use super::{FollowCamera, Level, MapView, camera_tile};
use crate::{
    replication::ClientWorld,
    runtime_text::Labels,
    scene_capture::{CityLoadingPixels, SceneCapture},
    sky_view::SkySurfaceClimate,
};
use bevy::{
    camera::visibility::{VisibilitySystems, VisibleEntities},
    ecs::system::SystemParam,
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_characters::view::{CharacterAssets, CharacterVisual};
use std::{
    any::TypeId,
    time::{Duration, Instant},
};

const COUNT: usize = 6;
const ACCENT: [f32; 4] = [0.55, 0.84, 0.96, 1.0];
const ERROR: [f32; 4] = [1.0, 0.60, 0.43, 1.0];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Connection,
    Map,
    Actor,
}

#[derive(Default, Resource)]
pub(crate) struct Screen {
    ready: [bool; COUNT],
    fault: Option<Fault>,
}

impl Screen {
    fn complete(&self) -> bool {
        self.fault.is_none() && self.ready.iter().all(|&ok| ok)
    }

    fn progress(&self) -> usize {
        self.ready.iter().filter(|&&ok| ok).count()
    }

    fn caption<'a>(&self, labels: &'a Labels) -> Option<&'a str> {
        let text = labels.city_loading.as_ref()?;
        Some(match self.fault {
            Some(Fault::Connection) => &text.disconnected,
            Some(Fault::Map) => &text.map_error,
            Some(Fault::Actor) => &text.actor_error,
            None => &text.stages[self.ready.iter().position(|&ok| !ok)?],
        })
    }

    pub(crate) fn draw(&self, ui: &Ui, labels: &Labels) {
        let (Some(text), Some(caption)) = (labels.city_loading.as_ref(), self.caption(labels))
        else {
            return;
        };
        let viewport = ui.main_viewport();
        let [x, y] = viewport.work_pos();
        let [w, h] = viewport.work_size();
        if w < 220.0 || h < 120.0 {
            return;
        }
        let count = self.progress();
        let counter = format!("{count} / {COUNT}");
        let (heading, right, accent) = if self.fault.is_some() {
            (text.help.as_str(), "", ERROR)
        } else {
            (oren_shared::GAME_TITLE, counter.as_str(), ACCENT)
        };
        let normal = ui.current_font_size();
        let text_width = ui.calc_text_size(caption)[0]
            .max(ui.calc_text_size(heading)[0] + ui.calc_text_size(right)[0] + normal);
        let unit = normal
            .min(normal * (w - 24.0) / (text_width + 2.0 * normal))
            .min(h / 8.0);
        let _font = ui.push_font_with_size(None, unit);
        let width = (26.0 * unit)
            .max(ui.calc_text_size(caption)[0] + 2.0 * unit)
            .min(w - 24.0);
        let height = 5.2 * unit;
        let left = x + (w - width) * 0.5;
        let top = y + h - height - (h * 0.075).max(12.0);
        ui.window("###city-loading")
            .position([left, top], Condition::Always)
            .size([width, height], Condition::Always)
            .flags(
                WindowFlags::NO_DECORATION
                    | WindowFlags::NO_INPUTS
                    | WindowFlags::NO_SAVED_SETTINGS
                    | WindowFlags::NO_NAV
                    | WindowFlags::NO_FOCUS_ON_APPEARING,
            )
            .bg_alpha(0.94)
            .build(|| {
                let draw = ui.get_window_draw_list();
                let start = left + unit;
                let end = left + width - unit;
                let title_y = top + unit * 0.70;
                draw.add_text([start, title_y], accent, heading);
                draw.add_text([end - ui.calc_text_size(right)[0], title_y], accent, right);
                draw.add_text([start, top + 2.15 * unit], [0.96, 0.98, 1.0, 1.0], caption);
                let gap = unit * 0.26;
                let stride = (end - start + gap) / COUNT as f32;
                let pulse = 0.5 + 0.5 * (ui.time() * 3.2).sin() as f32;
                for i in 0..COUNT {
                    let a = start + i as f32 * stride;
                    let color = if i < count {
                        accent
                    } else if i == count && self.fault.is_none() {
                        [
                            0.24 + 0.12 * pulse,
                            0.38 + 0.24 * pulse,
                            0.44 + 0.30 * pulse,
                            1.0,
                        ]
                    } else {
                        [0.20, 0.25, 0.31, 1.0]
                    };
                    draw.add_rect(
                        [a, top + 4.0 * unit],
                        [a + stride - gap, top + 4.25 * unit],
                        color,
                    )
                    .rounding(0.125 * unit)
                    .filled(true)
                    .build();
                }
            });
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Screen>()
        .init_resource::<Presented>()
        .add_systems(
            PostUpdate,
            observe
                .after(VisibilitySystems::CheckVisibility)
                .run_if(resource_exists::<Screen>),
        );
}

#[derive(Default, Resource)]
struct Presented {
    capture: SceneCapture,
    visible: bool,
    sun_at_request: f32,
    last_pixels: Option<CityLoadingPixels>,
    retry_at: Option<Instant>,
    requests: u32,
    rejected: u32,
    timeouts: u32,
    trace: ProgressLog,
}

impl Presented {
    fn can_request(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|due| now >= due)
    }

    fn defer(&mut self, now: Instant) {
        let failures = self.rejected.saturating_add(self.timeouts);
        let delay = Duration::from_millis(500) * (1 << failures.saturating_sub(1).min(2));
        self.retry_at = Some(now + delay);
    }
}

#[derive(Default)]
struct ProgressLog {
    started: Option<Instant>,
    previous: Option<(Instant, &'static str)>,
}

impl ProgressLog {
    fn update(&mut self, now: Instant, waiting: &'static str) -> Option<Duration> {
        let start = *self.started.get_or_insert(now);
        if let Some((at, previous)) = self.previous {
            let elapsed = now.duration_since(at);
            if waiting != "ready"
                && (elapsed < Duration::from_millis(250)
                    || (previous == waiting && elapsed < Duration::from_secs(5)))
            {
                return None;
            }
        }
        self.previous = Some((now, waiting));
        Some(now.duration_since(start))
    }
}

fn verify_composite(event: On<ScreenshotCaptured>, mut pending: ResMut<Presented>) {
    if !pending.capture.matches(event.entity) {
        return;
    }
    pending.last_pixels = event
        .image
        .clone()
        .try_into_dynamic()
        .ok()
        .and_then(|image| CityLoadingPixels::measure(&image.into_rgb8()));
    let visible = pending
        .last_pixels
        .is_some_and(|s| s.visible(pending.sun_at_request));
    pending.visible = pending.capture.receive(event.entity, visible);
    if !pending.visible {
        pending.rejected += 1;
        pending.defer(Instant::now());
    }
}

#[derive(SystemParam)]
struct Scene<'w, 's> {
    client: Res<'w, ClientWorld>,
    map: NonSend<'w, MapView>,
    assets: Res<'w, CharacterAssets>,
    actors: Query<'w, 's, &'static CharacterVisual>,
    cameras: Query<'w, 's, (Entity, &'static Camera, &'static VisibleEntities), With<FollowCamera>>,
    crowns: Query<'w, 's, (), With<super::trees::NearCanopy>>,
    climate: Res<'w, SkySurfaceClimate>,
    renderer: Res<'w, crate::capture_pipelines::Readiness>,
    shots: Query<'w, 's, Entity, With<Screenshot>>,
    controls: Res<'w, crate::client_input::InputRuntime>,
}

fn street(near: Option<(bool, bool)>, failed: bool) -> (bool, bool) {
    match near {
        Some((true, true)) => (true, false),
        Some(_) => (false, true),
        None => (false, failed),
    }
}

fn observe(
    scene: Scene,
    mut screen: ResMut<Screen>,
    mut pending: ResMut<Presented>,
    mut commands: Commands,
) {
    let identity = scene.client.identity.as_ref();
    let actor = identity
        .zip(scene.client.snapshots.latest())
        .and_then(|(id, frame)| {
            frame
                .players
                .iter()
                .find(|p| p.identity.entity == id.entity && p.identity.player == id.player)
        });
    let tile = actor.and_then(|actor| camera_tile(Vec3::from_array(actor.position)));
    let (street_ready, failed) = tile.map_or((false, false), |id| {
        let near = scene
            .map
            .active
            .get(&id)
            .filter(|mesh| mesh.level == Level::Near)
            .map(|mesh| (!mesh.parts.is_empty(), mesh.camera.is_some()));
        street(
            near,
            scene.map.failed.contains_key(&id) || scene.map.read_failures.contains(&id),
        )
    });
    let bound = actor.is_some_and(|actor| {
        scene.actors.iter().any(|visual| {
            visual.id() == actor.identity.entity
                && visual.visible_skin() == Some(actor.skin)
                && visual.active_model().is_some()
        })
    });
    let view = scene.cameras.single().ok();
    let size = view.and_then(|(_, camera, _)| camera.physical_viewport_size());
    let camera = view.and_then(|(id, camera, _)| camera.is_active.then_some(id));
    // Both anchors must belong to this camera. ViewVisibility alone also
    // includes meshes seen only by the shadow maps, without a colour pass.
    let anchor = view.and_then(|(_, _, visible)| {
        let mesh = scene.map.active.get(&tile?)?;
        mesh.parts.iter().find_map(|(part, _)| {
            visible
                .iter(TypeId::of::<Mesh3d>())
                .any(|id| id == part)
                .then_some(*part)
        })
    });
    let canopy = view.and_then(|(_, _, visible)| {
        visible
            .iter(TypeId::of::<Mesh3d>())
            .copied()
            .filter(|&id| scene.crowns.contains(id))
            .min_by_key(|id| id.to_bits())
    });
    let viewport = street_ready
        && size.is_some_and(|v| v.min_element() > 0)
        && camera
            .zip(anchor)
            .is_some_and(|(view, mesh)| scene.renderer.city_visible(view, mesh, canopy));
    let fault = if scene.client.disconnected.is_some() {
        Some(Fault::Connection)
    } else if failed {
        Some(Fault::Map)
    } else if scene.assets.failure().is_some() {
        Some(Fault::Actor)
    } else {
        None
    };
    if screen.fault != fault
        && let Some(reason) = fault
    {
        warn!(?reason, ?tile, assets = ?scene.assets.failure(), connection = ?scene.client.disconnected,
            "Не удалось подготовить город к запуску");
    }
    screen.fault = fault;
    // The terrain shader can be ready before the main colour pass is composited.
    // Accept an actual GPU frame, keeping the probe in memory only.
    let now = Instant::now();
    let blocked = scene.controls.modal();
    let another_capture = scene.shots.iter().any(|e| !pending.capture.matches(e));
    if viewport
        && bound
        && fault.is_none()
        && !pending.visible
        && !blocked
        && !another_capture
        && pending.can_request(now)
    {
        let before = pending.capture.losses().0;
        let request = pending.capture.request_at(&mut commands, now);
        let timeouts = pending.capture.losses().0 - before;
        pending.timeouts += timeouts;
        match request {
            Ok(Some(entity)) => {
                pending.requests += 1;
                pending.sun_at_request = scene.climate.sun_elevation_degrees;
                commands.entity(entity).observe(verify_composite);
            }
            Ok(None) => {}
            Err(reason) => {
                warn!("Город ещё не отрисован. {reason}");
                pending.capture = SceneCapture::default();
                pending.defer(now);
            }
        }
    }
    screen.ready = [
        identity.is_some(),
        actor.is_some(),
        street_ready,
        scene.assets.ready(),
        bound,
        viewport && pending.visible,
    ];
    let waiting = if fault.is_some() {
        "fault"
    } else if identity.is_none() {
        "connection"
    } else if actor.is_none() {
        "player_snapshot"
    } else if !street_ready {
        "near_tile"
    } else if !scene.assets.ready() {
        "character_assets"
    } else if !bound {
        "active_skin"
    } else if camera.is_none() || size.is_none_or(|v| v.min_element() == 0) {
        "camera"
    } else if anchor.is_none() {
        "camera_visible_tile_mesh"
    } else if !viewport {
        "colour_pipelines"
    } else if pending.visible {
        "ready"
    } else if blocked {
        "modal"
    } else if another_capture {
        "other_screenshot"
    } else if pending.rejected > 0 {
        "rejected_pixels"
    } else {
        "gpu_readback"
    };
    if let Some(elapsed) = pending.trace.update(now, waiting) {
        info!(target: "oren_startup", event = "city_loading", waiting, elapsed_ms = elapsed.as_millis() as u64,
            tick = ?scene.client.snapshots.latest().map(|s| s.tick), ?tile, ready = ?screen.ready, ?fault,
            ?camera, ?size, ?anchor, ?canopy, pipelines_ready = viewport,
            sun_elevation = scene.climate.sun_elevation_degrees, requests = pending.requests,
            rejected = pending.rejected, timeouts = pending.timeouts, pixels = ?pending.last_pixels,
            "Готовность городского кадра");
    }
    if screen.complete() {
        scene.renderer.clear_city();
        info!(?tile, "Персонаж и стартовый участок города готовы");
        commands.remove_resource::<Screen>();
    }
}
