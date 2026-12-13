//! Opt-in startup measurements independent of scripted input and warm-up policy.

pub(crate) mod city;

use crate::{
    capture_pipelines::ArenaReadiness,
    renderer_startup::bootstrap::ChildStartup,
    scene_capture::{SceneCapture, scene_pixels_visible},
};
use bevy::{
    diagnostic::{FrameCount, update_frame_count},
    prelude::*,
    render::{
        renderer::RenderAdapterInfo,
        view::screenshot::{Screenshot, ScreenshotCaptured},
    },
    window::PrimaryWindow,
};
use oren_shared::Permission;
use oren_sim::ControlDiagnostics;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SAMPLE_LIMIT: Duration = Duration::from_secs(45);

#[derive(Clone, Copy)]
pub(crate) struct LaunchClock {
    enter: Instant,
    unix_start: SystemTime,
}

impl LaunchClock {
    pub(crate) fn from_environment() -> Option<Self> {
        (std::env::var_os("OREN_STARTUP_TRACE").as_deref() == Some(std::ffi::OsStr::new("1")))
            .then(Self::now)
    }

    pub(crate) fn now() -> Self {
        Self {
            enter: Instant::now(),
            unix_start: SystemTime::now(),
        }
    }

    pub(crate) fn elapsed_ms(self) -> f64 {
        self.enter.elapsed().as_secs_f64() * 1_000.0
    }

    pub(crate) fn log_ready(self, log_started_ms: f64) {
        let main_unix_ms = self
            .unix_start
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|duration| duration.as_millis());
        tracing::info!(
            target: "oren_startup",
            event = "run_log_ready",
            pid = std::process::id(),
            ?main_unix_ms,
            log_started_ms,
            elapsed_ms = self.elapsed_ms(),
        );
    }
}

#[derive(Clone, Copy, Resource)]
pub(crate) struct SessionTrace {
    pub(crate) clock: LaunchClock,
    // This role is assigned when the embedded server processes Hello.
    pub(crate) role: Permission,
    pub(crate) scene: &'static str,
}

impl SessionTrace {
    pub(crate) fn warmup(self, phase: &'static str, virtual_secs: f32, rig_count: usize) {
        tracing::info!(
            target: "oren_startup",
            event = phase,
            role = ?self.role,
            scene = self.scene,
            elapsed_ms = self.clock.elapsed_ms(),
            virtual_secs,
            rig_count,
        );
    }
}

#[derive(Default)]
pub(crate) struct ControlMilestones {
    input: bool,
    movement: bool,
}

impl ControlMilestones {
    pub(crate) fn complete(&self) -> bool {
        self.input && self.movement
    }

    fn observe(&mut self, diagnostics: ControlDiagnostics) -> [bool; 2] {
        let first = [
            !self.input && diagnostics.accepted_inputs > 0,
            !self.movement && diagnostics.observed_movement,
        ];
        self.input |= first[0];
        self.movement |= first[1];
        first
    }

    pub(crate) fn report(
        &mut self,
        trace: SessionTrace,
        tick: u64,
        diagnostics: ControlDiagnostics,
    ) {
        let elapsed_ms = trace.clock.elapsed_ms();
        let events = ["first_authoritative_input", "first_authoritative_movement"];
        for (occurred, event) in self.observe(diagnostics).into_iter().zip(events) {
            if occurred {
                tracing::info!(
                    target: "oren_startup",
                    event,
                    role = ?trace.role,
                    scene = trace.scene,
                    elapsed_ms,
                    simulation_tick = tick,
                    accepted_through_step = diagnostics.accepted_inputs,
                    last_sequence_through_step = ?diagnostics.last_sequence,
                );
            }
        }
    }
}

#[derive(Default, Resource)]
struct ArenaProbe {
    capture: SceneCapture,
    requested: Option<FrameRequest>,
    finished: bool,
}

struct FrameRequest {
    entity: Entity,
    elapsed_ms: f64,
    frame: u32,
}

pub(crate) fn install_arena_sample(app: &mut App) {
    app.init_resource::<ArenaProbe>()
        .add_systems(Last, sample_arena.after(update_frame_count));
}

#[expect(clippy::too_many_arguments)]
fn sample_arena(
    mut commands: Commands,
    trace: Res<SessionTrace>,
    readiness: Res<ArenaReadiness>,
    mut probe: ResMut<ArenaProbe>,
    frame: Res<FrameCount>,
    windows: Query<&Window, With<PrimaryWindow>>,
    in_flight: Query<Entity, With<Screenshot>>,
    mut startup: Option<ResMut<ChildStartup>>,
    warmup: Res<crate::shader_warmup::ShaderWarmupState>,
) {
    let supervised = startup.is_some();
    let active = windows
        .single()
        .is_ok_and(|window| window_eligible(window, supervised));
    if let Some(startup) = startup.as_mut()
        && let Err(error) = startup
            .apply_permit()
            .and_then(|()| startup.window_state(active))
    {
        warn!("Startup handoff: {error}");
        return;
    }
    if probe.finished {
        return;
    }
    if !supervised && trace.clock.enter.elapsed() >= SAMPLE_LIMIT {
        if let Some(request) = probe.requested.take() {
            commands.entity(request.entity).try_remove::<Screenshot>();
        }
        finish_without_sample(&mut probe, *trace, "sample_window_expired");
        return;
    }
    if !readiness.ready()
        || !active
        || (supervised && !warmup.done())
        || in_flight
            .iter()
            .any(|entity| !probe.capture.matches(entity))
    {
        return;
    }
    let elapsed_ms = trace.clock.elapsed_ms();
    match probe.capture.request(&mut commands) {
        Ok(Some(entity)) => {
            probe.requested = Some(FrameRequest {
                entity,
                elapsed_ms,
                frame: frame.0,
            });
            commands.entity(entity).observe(observe_arena);
        }
        Ok(None) => {}
        Err(_) => finish_without_sample(&mut probe, *trace, "readback_attempts_exhausted"),
    }
}

fn window_eligible(window: &Window, supervised: bool) -> bool {
    let [width, height] = if supervised { [1, 1] } else { [1280, 720] };
    window.focused && window.physical_width() >= width && window.physical_height() >= height
}

fn finish_without_sample(probe: &mut ArenaProbe, trace: SessionTrace, reason: &'static str) {
    probe.finished = true;
    let (timeouts, rejected) = probe.capture.losses();
    tracing::info!(
        target: "oren_startup",
        event = "arena_composed_frame_unverified",
        role = ?trace.role,
        scene = trace.scene,
        elapsed_ms = trace.clock.elapsed_ms(),
        reason,
        attempts = probe.capture.attempts(),
        timeouts,
        rejected,
    );
}

#[expect(clippy::too_many_arguments)]
fn observe_arena(
    captured: On<ScreenshotCaptured>,
    trace: Res<SessionTrace>,
    mut probe: ResMut<ArenaProbe>,
    frame: Res<FrameCount>,
    mut startup: Option<ResMut<ChildStartup>>,
    adapter: Option<Res<RenderAdapterInfo>>,
    readiness: Res<ArenaReadiness>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    let delivered_ms = trace.clock.elapsed_ms();
    if probe.finished || !probe.capture.matches(captured.entity) {
        return;
    }
    let Some(request) = probe.requested.take() else {
        return;
    };
    let image = captured
        .image
        .clone()
        .try_into_dynamic()
        .ok()
        .map(image::DynamicImage::into_rgb8);
    let usable = image.as_ref().is_some_and(scene_pixels_visible)
        && (startup.is_none()
            || (readiness.ready()
                && windows
                    .single()
                    .is_ok_and(|window| window_eligible(window, true))));
    if !probe.capture.receive(captured.entity, usable) {
        return;
    }
    let Some(image) = image else {
        return;
    };
    if let Some(startup) = startup.as_mut() {
        let Some(adapter) = adapter else {
            return;
        };
        if let Err(error) = startup.verified_frame(adapter.backend) {
            warn!("Startup frame rejected: {error}");
            return;
        }
    }
    probe.finished = true;
    tracing::info!(
        target: "oren_startup",
        event = "first_verified_composed_arena_sample",
        role = ?trace.role,
        scene = trace.scene,
        request_ms = request.elapsed_ms,
        request_frame = request.frame,
        delivered_ms,
        callback_frame = frame.0,
        validated_ms = trace.clock.elapsed_ms(),
        attempts = probe.capture.attempts(),
        width = image.width(),
        height = image.height(),
    );
}
