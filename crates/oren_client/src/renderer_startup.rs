//! Adapter selection and an OS-decorated diagnostic window when no renderer exists.

pub(crate) mod bootstrap;
mod supervisor;

use std::{error::Error, fs};
use wgpu::{
    Backends, DeviceType, Instance, InstanceDescriptor, PowerPreference, RequestAdapterOptions,
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

/// The adapter the renderer picked: name, integrated GPU, software fallback.
static ADAPTER: std::sync::OnceLock<(String, bool, bool)> = std::sync::OnceLock::new();

/// The adapter chosen at startup, once `select_backend` has run.
pub(crate) fn adapter() -> Option<&'static (String, bool, bool)> {
    ADAPTER.get()
}

pub(super) fn select_backend() -> Result<Backends, Box<dyn Error>> {
    let mut diagnostics = Vec::new();
    let requested = match std::env::var("OREN_RENDER_BACKEND") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let candidates = backend_candidates(requested.as_deref(), cfg!(target_os = "windows"))?;
    for software in [false, true] {
        for &backend in candidates {
            let instance = Instance::new(InstanceDescriptor {
                backends: backend,
                ..InstanceDescriptor::new_without_display_handle()
            });
            let options = RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                force_fallback_adapter: software,
                ..Default::default()
            };
            match bevy::tasks::block_on(instance.request_adapter(&options)) {
                Ok(adapter) => {
                    let info = adapter.get_info();
                    if !software && info.device_type == DeviceType::Cpu {
                        continue;
                    }
                    if prefer_vulkan(
                        requested.as_deref(),
                        backend,
                        software,
                        info.vendor,
                        &info.name,
                    ) {
                        let reason = format!(
                            "DirectX 12 на {} не прошёл проверку первого кадра города. Пробуем Vulkan",
                            info.name
                        );
                        bevy::log::warn!("{reason}");
                        diagnostics.push(reason);
                        continue;
                    }
                    let _ = ADAPTER.set((
                        info.name.clone(),
                        info.device_type == DeviceType::IntegratedGpu,
                        software,
                    ));
                    println!(
                        "Графика: {:?}, {}, программный адаптер: {software}",
                        info.backend, info.name
                    );
                    bevy::log::info!(
                        "Графика: {:?}, {}, программный адаптер: {software}",
                        info.backend,
                        info.name
                    );
                    fs::write(
                        "userdata/reports/renderer.json",
                        serde_json::to_vec_pretty(&serde_json::json!({
                            "backend": format!("{:?}", info.backend), "adapter": info.name,
                            "software": software, "previous_attempts": diagnostics,
                            "vendor": info.vendor, "device": info.device,
                            "driver": info.driver, "driver_info": info.driver_info
                        }))?,
                    )?;
                    return Ok(backend);
                }
                Err(error) => diagnostics.push(format!("{backend:?}: {error}")),
            }
        }
    }
    Err(diagnostics.join("; ").into())
}

// DX12 creates a device here but leaves the city blank. Prefer Vulkan
// unless the player explicitly picked a backend.
fn prefer_vulkan(
    requested: Option<&str>,
    backend: Backends,
    software: bool,
    vendor: u32,
    adapter: &str,
) -> bool {
    requested.is_none()
        && !software
        && backend == Backends::DX12
        && vendor == 0x10de
        && adapter
            .trim()
            .eq_ignore_ascii_case("NVIDIA GeForce RTX 3060 Ti")
}

fn backend_candidates(
    requested: Option<&str>,
    windows: bool,
) -> Result<&'static [Backends], &'static str> {
    match (requested, windows) {
        (None, true) => Ok(&[Backends::DX12, Backends::VULKAN]),
        (None | Some("vulkan"), _) => Ok(&[Backends::VULKAN]),
        (Some("dx12"), true) => Ok(&[Backends::DX12]),
        _ => Err("OREN_RENDER_BACKEND принимает vulkan или dx12 в Windows"),
    }
}

struct FailureWindow {
    window: Option<Window>,
    error: Option<String>,
    title: String,
}

impl ApplicationHandler for FailureWindow {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        match event_loop.create_window(
            Window::default_attributes()
                .with_title(&self.title)
                .with_inner_size(LogicalSize::new(1000.0, 160.0))
                .with_resizable(false),
        ) {
            Ok(window) => self.window = Some(window),
            Err(error) => {
                self.error = Some(error.to_string());
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if matches!(event, WindowEvent::CloseRequested) {
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::Wait);
    }
}

pub(super) fn show_failure_window(title: String) -> Result<(), Box<dyn Error>> {
    let event_loop = EventLoop::new()?;
    let mut window = FailureWindow {
        window: None,
        error: None,
        title,
    };
    event_loop.run_app(&mut window)?;
    if let Some(error) = window.error {
        return Err(error.into());
    }
    if window.window.is_none() {
        return Err("Окно диагностики не было создано".into());
    }
    Ok(())
}
