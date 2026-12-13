//! First composed-frame handoff for an ordinary supervised city window.

use super::{SessionTrace, window_eligible};
use crate::{
    capture_pipelines::foreground::{ForegroundReadiness, ReadyStamp},
    renderer_startup::bootstrap::{ChildStartup, StartupPermission},
    scene_capture::{SceneCapture, city_capture_extent_supported, city_scene_pixels_visible},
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
use image::RgbImage;

#[derive(Default, Resource)]
struct CityProbe {
    capture: SceneCapture,
    ticket: Option<Ticket>,
    active_logged: bool,
    active_observed_since_ms: Option<f64>,
    material_logged: bool,
    exhausted: bool,
    verified: bool,
}

#[derive(Clone, Copy)]
struct Ticket {
    entity: Entity,
    stamp: ReadyStamp,
    requested_ms: f64,
}

/// Called only for an ordinary city that already has an owned supervisor.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<CityProbe>()
        .add_systems(Last, sample.after(update_frame_count));
}

fn active_window_size(window: &Window) -> Option<UVec2> {
    window_eligible(window, true)
        .then(|| UVec2::new(window.physical_width(), window.physical_height()))
}

#[expect(clippy::too_many_arguments)]
fn sample(
    mut commands: Commands,
    mut startup: ResMut<ChildStartup>,
    permission: Res<StartupPermission>,
    trace: Res<SessionTrace>,
    ready: Res<ForegroundReadiness>,
    mut probe: ResMut<CityProbe>,
    windows: Query<&Window, With<PrimaryWindow>>,
    in_flight: Query<Entity, With<Screenshot>>,
) {
    let active = windows.single().ok().and_then(active_window_size);
    if let Err(error) = startup
        .apply_permit()
        .and_then(|()| startup.window_state(active.is_some()))
    {
        warn!("City startup handoff: {error}");
        return;
    }
    let Some(active_size) = active else {
        probe.active_observed_since_ms = None;
        return;
    };
    if permission.enabled() || probe.verified || probe.exhausted {
        return;
    }
    let elapsed_ms = trace.clock.elapsed_ms();
    let active_observed_since_ms = *probe.active_observed_since_ms.get_or_insert(elapsed_ms);
    let size_supported = city_capture_extent_supported(active_size.x, active_size.y);
    if !probe.active_logged {
        probe.active_logged = true;
        tracing::info!(target: "oren_startup", event = "city_primary_window_eligible",
            elapsed_ms, active_observed_since_ms, ?active_size, size_supported);
    }
    if !size_supported {
        return;
    }
    let Some(stamp) = ready.city_stamp().filter(|stamp| stamp.size == active_size) else {
        return;
    };
    if !probe.material_logged {
        probe.material_logged = true;
        tracing::info!(target: "oren_startup", event = "city_primary_materials_ready",
            elapsed_ms = trace.clock.elapsed_ms(), ?stamp);
    }
    if in_flight
        .iter()
        .any(|entity| !probe.capture.matches(entity))
    {
        return;
    }
    match probe.capture.request(&mut commands) {
        Ok(Some(entity)) => {
            probe.ticket = Some(Ticket {
                entity,
                stamp,
                requested_ms: trace.clock.elapsed_ms(),
            });
            commands.entity(entity).observe(observe);
        }
        Ok(None) => {}
        Err(reason) => {
            probe.exhausted = true;
            warn!(target: "oren_startup", event = "city_first_frame_readback_exhausted",
                elapsed_ms = trace.clock.elapsed_ms(), reason);
        }
    }
}

fn is_current_composed_frame(
    ticket: ReadyStamp,
    current: Option<ReadyStamp>,
    active: bool,
    pixels: Option<&RgbImage>,
) -> bool {
    active
        && current.is_some_and(|stamp| stamp.continues(ticket))
        && pixels.is_some_and(|image| {
            image.dimensions() == (ticket.size.x, ticket.size.y) && city_scene_pixels_visible(image)
        })
}

#[expect(clippy::too_many_arguments)]
fn observe(
    captured: On<ScreenshotCaptured>,
    mut startup: ResMut<ChildStartup>,
    trace: Res<SessionTrace>,
    ready: Res<ForegroundReadiness>,
    adapter: Option<Res<RenderAdapterInfo>>,
    mut probe: ResMut<CityProbe>,
    frame: Res<FrameCount>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    if probe.verified || !probe.capture.matches(captured.entity) {
        return;
    }
    let Some(ticket) = probe
        .ticket
        .take()
        .filter(|ticket| ticket.entity == captured.entity)
    else {
        return;
    };
    let rgb = captured
        .image
        .clone()
        .try_into_dynamic()
        .ok()
        .map(image::DynamicImage::into_rgb8);
    let active_size = windows.single().ok().and_then(active_window_size);
    let current = ready.city_stamp();
    let composed = is_current_composed_frame(
        ticket.stamp,
        current,
        active_size == Some(ticket.stamp.size),
        rgb.as_ref(),
    );
    if !probe
        .capture
        .receive(ticket.entity, composed && adapter.is_some())
    {
        tracing::debug!(target: "oren_startup", event = "city_first_frame_readback_rejected",
            elapsed_ms = trace.clock.elapsed_ms(),
            active_observed_since_ms = ?probe.active_observed_since_ms, ?active_size, ?current,
            requested = ?ticket.stamp, decoded_size = ?rgb.as_ref().map(RgbImage::dimensions),
            adapter_present = adapter.is_some());
        return;
    }
    let Some(adapter) = adapter else {
        return;
    };
    if let Err(reason) = startup.verified_frame(adapter.backend) {
        warn!("City startup frame rejected: {reason}");
        return;
    }
    probe.verified = true;
    tracing::info!(target: "oren_startup", event = "city_first_verified_composed_frame",
        request_ms = ticket.requested_ms, elapsed_ms = trace.clock.elapsed_ms(),
        render_frame = ticket.stamp.rendered, callback_main_frame = frame.0,
        backend = ?adapter.backend, viewport = ?ticket.stamp.size,
        active_observed_since_ms = ?probe.active_observed_since_ms,
        capture_attempts = probe.capture.attempts());
}
