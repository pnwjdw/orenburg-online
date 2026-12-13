//! In-game capture for the primary window, with one active request at a time.

mod settings;

use crate::{client_input::InputRuntime, replication::ClientWorld, settings_ui::SettingsRuntime};
use bevy::{
    diagnostic::FrameCount,
    prelude::*,
    render::view::screenshot::{Capturing, Screenshot, ScreenshotCaptured},
    window::PrimaryWindow,
};
use bevy_input::keyboard::KeyCode;
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_client::input::{Action, Binding, BindingsDefinition, ControlContext, PhysicalButton};
use settings::{Format, Settings, Size};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const KEY_CHOICES: [KeyCode; 7] = [
    KeyCode::F2,
    KeyCode::F4,
    KeyCode::F5,
    KeyCode::F8,
    KeyCode::F9,
    KeyCode::F11,
    KeyCode::F12,
];

#[derive(Component)]
pub(crate) struct RetiredReadback;

pub(crate) fn retire_readback(world: &mut World, request: Entity) {
    let Ok(mut entity) = world.get_entity_mut(request) else {
        return;
    };
    // Bevy still inserts Captured on the engine's original entity before it
    // delivers a late response. Only the renderer can dispose of it then.
    if entity.contains::<Capturing>() {
        entity.insert(RetiredReadback);
    } else {
        entity.despawn();
    }
}

#[derive(Debug)]
pub(crate) struct SavedScreenshot {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

type Outcome = Result<SavedScreenshot, String>;

const MAX_ATTEMPTS: u8 = 3;
const READBACK_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(300);

struct Request {
    config: Settings,
    number: u8,
}

struct CaptureAfterUi {
    request: Request,
    wait_for_dialog: bool,
    first_clear_frame: Option<u32>,
}

struct Capture {
    entity: Entity,
    started: Instant,
    request: Request,
}

struct Retry {
    ready: Instant,
    request: Request,
}

enum WriterOutcome {
    Finished(Outcome),
    Blank(Request),
}

#[derive(Resource)]
pub(crate) struct Screenshots {
    directory: PathBuf,
    root: PathBuf,
    active: Settings,
    draft: Settings,
    pending_ui: Option<CaptureAfterUi>,
    inflight: Option<Capture>,
    retry: Option<Retry>,
    writer: Option<JoinHandle<WriterOutcome>>,
    result: Option<(Instant, Outcome)>,
    settings_error: Option<String>,
}

impl Screenshots {
    pub(crate) fn new(directory: PathBuf, root: PathBuf) -> Self {
        let directory = root.join(directory);
        let active = settings::load(&directory);
        Self {
            directory,
            root,
            draft: active.clone(),
            active,
            pending_ui: None,
            inflight: None,
            retry: None,
            writer: None,
            result: None,
            settings_error: None,
        }
    }

    fn busy(&self) -> bool {
        self.pending_ui.is_some()
            || self.inflight.is_some()
            || self.retry.is_some()
            || self.writer.is_some()
    }

    fn request_button(&mut self) {
        self.pending_ui = Some(CaptureAfterUi {
            request: Request {
                config: self.active.clone(),
                number: 1,
            },
            wait_for_dialog: true,
            first_clear_frame: None,
        });
    }

    fn note_dialog_frame(&mut self, frame: u32, open: bool) {
        if let Some(pending) = &mut self.pending_ui {
            if open && pending.wait_for_dialog {
                pending.first_clear_frame = None;
            } else {
                // The toast is omitted whenever a capture is pending. This pass
                // produces the first draw list without the blocked screenshot UI.
                pending.first_clear_frame.get_or_insert(frame);
            }
        }
    }

    fn next_attempt(&mut self, physical: bool, now: Instant, frame: u32) -> Option<Request> {
        if self.inflight.is_some() || self.writer.is_some() {
            return None;
        }
        if let Some(retry) = self.retry.take_if(|retry| retry.ready <= now) {
            return Some(retry.request);
        }
        if self.retry.is_some() {
            return None;
        }
        // ImGui may have already appended its draw list for this frame.
        // Both button capture and a repeat hotkey wait for a clean pass.
        if let Some(pending) = self.pending_ui.take_if(|pending| {
            pending
                .first_clear_frame
                .is_some_and(|clean| (1..=u32::MAX / 2).contains(&frame.wrapping_sub(clean)))
        }) {
            self.result = None;
            return Some(pending.request);
        }
        if self
            .pending_ui
            .as_ref()
            .is_some_and(|pending| !pending.wait_for_dialog || self.result.is_some())
        {
            return None;
        }
        let request = physical.then(|| Request {
            config: self.active.clone(),
            number: 1,
        })?;
        if self.result.take().is_some() {
            self.pending_ui = Some(CaptureAfterUi {
                request,
                wait_for_dialog: false,
                first_clear_frame: None,
            });
            return None;
        }
        Some(request)
    }

    fn start_attempt(&mut self, commands: &mut Commands, now: Instant, request: Request) {
        let entity = commands
            .spawn(Screenshot::primary_window())
            .observe(captured)
            .id();
        self.inflight = Some(Capture {
            entity,
            started: now,
            request,
        });
    }

    fn expire_readback(&mut self, commands: &mut Commands, now: Instant) {
        let Some(capture) = self
            .inflight
            .take_if(|capture| now.saturating_duration_since(capture.started) >= READBACK_TIMEOUT)
        else {
            return;
        };
        let entity = capture.entity;
        commands.queue(move |world: &mut World| retire_readback(world, entity));
        self.retry_after(capture.request, now, "Игра не получила кадр для снимка");
    }

    fn retry_after(&mut self, mut request: Request, now: Instant, reason: &str) {
        if request.number >= MAX_ATTEMPTS {
            self.finish(Err(format!("{reason} после {MAX_ATTEMPTS} попыток")));
            return;
        }
        request.number += 1;
        self.retry = Some(Retry {
            ready: now + RETRY_INTERVAL,
            request,
        });
    }

    pub(crate) fn last_result(&self) -> Option<&Outcome> {
        self.result.as_ref().map(|(_, result)| result)
    }

    fn visible_notice(&self, now: Instant) -> Option<&Outcome> {
        if self.busy() {
            return None;
        }
        self.result.as_ref().and_then(|(when, result)| {
            (now.saturating_duration_since(*when) < Duration::from_secs(4)).then_some(result)
        })
    }

    fn finish(&mut self, result: Outcome) {
        match &result {
            Ok(saved) => info!(
                "Снимок {} × {}: {}",
                saved.width,
                saved.height,
                saved.path.display()
            ),
            Err(error) => warn!("Снимок: {error}"),
        }
        self.result = Some((Instant::now(), result));
    }

    fn apply(&mut self) -> Result<(), String> {
        self.draft
            .folder(&self.root)
            .map_err(|error| error.to_string())?;
        settings::save(&self.directory, &self.draft).map_err(|error| error.to_string())?;
        self.active = self.draft.clone();
        Ok(())
    }

    pub(crate) fn draw(
        &mut self,
        ui: &Ui,
        open: &mut bool,
        input: &InputRuntime,
        settings: &mut SettingsRuntime,
        frame: u32,
    ) {
        self.note_dialog_frame(frame, *open);
        if !*open {
            if let Some(result) = self.visible_notice(Instant::now()) {
                ui.window("Снимок экрана###screenshot-notice")
                    .position([20.0, 230.0], Condition::Always)
                    .flags(
                        WindowFlags::NO_INPUTS
                            | WindowFlags::NO_SAVED_SETTINGS
                            | WindowFlags::ALWAYS_AUTO_RESIZE,
                    )
                    .build(|| match result {
                        Ok(saved) => ui.text(format!(
                            "Снимок сохранён · {} × {}",
                            saved.width, saved.height
                        )),
                        Err(error) => ui.text_wrapped(error),
                    });
            }
            return;
        }

        let mut keep = true;
        let mut capture = false;
        ui.window("Скриншоты###screenshot")
            .opened(&mut keep)
            .position([400.0, 100.0], Condition::FirstUseEver)
            .size([445.0, 300.0], Condition::FirstUseEver)
            .build(|| {
                let mut format = Format::ALL
                    .iter()
                    .position(|choice| *choice == self.draft.format)
                    .unwrap_or(0);
                if screenshot_combo(ui, "Формат", &mut format, &["PNG (без потерь)", "JPEG"])
                    && let Some(&choice) = Format::ALL.get(format)
                {
                    self.draft.format = choice;
                }
                let sizes = Size::ALL;
                let mut size = sizes
                    .iter()
                    .position(|choice| *choice == self.draft.size)
                    .unwrap_or(0);
                if screenshot_combo(
                    ui,
                    "Разрешение",
                    &mut size,
                    &["Размер окна", "До 2160p", "До 1440p", "До 1080p", "До 720p"],
                ) && let Some(&choice) = sizes.get(size)
                {
                    self.draft.size = choice;
                }
                if self.draft.format == Format::Jpeg {
                    ui.slider("Качество JPEG", 1, 100, &mut self.draft.jpeg_quality);
                }
                ui.input_text("Папка", &mut self.draft.folder).build();
                if self.draft.folder.trim().is_empty() {
                    ui.text_disabled("По умолчанию: userdata/screenshots");
                }
                shortcut(ui, input, settings, &mut self.settings_error);
                if ui.button("Сохранить настройки") {
                    self.settings_error = self.apply().err();
                }
                ui.same_line();
                if !self.busy() && ui.button("Сделать снимок") {
                    match self.apply() {
                        Ok(()) => {
                            self.settings_error = None;
                            capture = true;
                        }
                        Err(error) => self.settings_error = Some(error),
                    }
                }
                if self.busy() {
                    ui.text_disabled("Сохраняю снимок…");
                }
                if let Some(error) = &self.settings_error {
                    ui.text_colored([1.0, 0.50, 0.45, 1.0], error);
                } else if let Some(result) = self.last_result() {
                    match result {
                        Ok(saved) => ui.text_wrapped(format!(
                            "{} × {} · {}",
                            saved.width,
                            saved.height,
                            saved.path.display()
                        )),
                        Err(error) => ui.text_wrapped(error),
                    }
                }
            });
        *open = keep && !capture;
        if capture {
            self.request_button();
        }
    }
}

impl Drop for Screenshots {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn screenshot_combo(ui: &Ui, label: &str, selected: &mut usize, options: &[&str]) -> bool {
    let Some(_combo) = ui.begin_combo(label, options.get(*selected).copied().unwrap_or("")) else {
        return false;
    };
    let mut changed = false;
    for (index, &option) in options.iter().enumerate() {
        let is_selected = index == *selected;
        let clicked = ui.selectable_config(option).selected(is_selected).build();
        if is_selected {
            ui.set_item_default_focus();
        }
        if clicked {
            *selected = index;
            changed = true;
        }
    }
    changed
}

fn shortcut(
    ui: &Ui,
    input: &InputRuntime,
    settings: &mut SettingsRuntime,
    error: &mut Option<String>,
) {
    let definition = input.active_bindings();
    let caption = definition
        .bindings
        .iter()
        .find(|binding| binding.action == Action::Screenshot)
        .map_or_else(
            || "Не назначена".to_owned(),
            |binding| match binding.button {
                PhysicalButton::Key(key) if binding.modifiers.is_empty() => format!("{key:?}"),
                button => format!("{:?} {button:?}", binding.modifiers),
            },
        );
    ui.text(format!("Клавиша снимка: {caption}"));
    let options = [
        "Выбрать клавишу",
        "F2",
        "F4",
        "F5",
        "F8",
        "F9",
        "F11",
        "F12",
    ];
    let mut selected = 0;
    if screenshot_combo(ui, "##screenshot-key", &mut selected, &options)
        && let Some(&key) = selected
            .checked_sub(1)
            .and_then(|index| KEY_CHOICES.get(index))
    {
        let mut candidate = settings.current().clone();
        *error = bind_shortcut(definition, key)
            .and_then(|bindings| {
                candidate.controls.bindings = Some(bindings);
                settings.replace(candidate)
            })
            .err();
    }
}

fn bind_shortcut(
    definition: &BindingsDefinition,
    key: KeyCode,
) -> Result<BindingsDefinition, String> {
    let mut next = definition.clone();
    next.bindings
        .retain(|binding| binding.action != Action::Screenshot);
    next.bindings.push(Binding {
        context: ControlContext::Global,
        action: Action::Screenshot,
        button: PhysicalButton::Key(key),
        modifiers: Default::default(),
    });
    next.validate().map_err(|error| error.to_string())?;
    Ok(next)
}

pub(crate) fn tick(
    mut commands: Commands,
    mut shots: ResMut<Screenshots>,
    mut input: ResMut<InputRuntime>,
    world: Res<ClientWorld>,
    frame: Res<FrameCount>,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    input.screenshot_open = world.screenshot_window;
    let physical = input.take_screenshot_press();
    let now = Instant::now();
    if shots.writer.as_ref().is_some_and(JoinHandle::is_finished)
        && let Some(writer) = shots.writer.take()
    {
        match writer.join() {
            Ok(WriterOutcome::Finished(result)) => shots.finish(result),
            Ok(WriterOutcome::Blank(request)) => {
                shots.retry_after(request, now, "Игра получила пустой кадр");
            }
            Err(_) => shots.finish(Err("Сохранение снимка прервано".into())),
        }
    }
    shots.expire_readback(&mut commands, now);
    let Some(request) = shots.next_attempt(physical, now, frame.0) else {
        return;
    };
    if !window
        .single()
        .is_ok_and(|window| window.physical_width() > 0 && window.physical_height() > 0)
    {
        shots.retry_after(request, now, "Окно игры недоступно для снимка");
        return;
    }
    if let Err(error) = request.config.folder(&shots.root) {
        shots.finish(Err(error.to_string()));
        return;
    }
    shots.start_attempt(&mut commands, now, request);
}

fn captured(event: On<ScreenshotCaptured>, mut shots: ResMut<Screenshots>) {
    if shots
        .inflight
        .as_ref()
        .is_none_or(|capture| capture.entity != event.entity)
    {
        return;
    }
    let Some(capture) = shots.inflight.take() else {
        return;
    };
    let image = event.image.clone();
    let root = shots.root.clone();
    match thread::Builder::new()
        .name("oren-screenshot".into())
        .spawn(move || match image.try_into_dynamic() {
            Ok(pixels) => save_readback(pixels, &root, capture.request),
            Err(error) => WriterOutcome::Finished(Err(error.to_string())),
        }) {
        Ok(writer) => shots.writer = Some(writer),
        Err(error) => shots.finish(Err(error.to_string())),
    }
}

fn zero_color(image: &image::DynamicImage) -> bool {
    let format = image.color();
    let bytes_per_pixel = usize::from(format.bytes_per_pixel());
    let alpha_bytes = if format.has_alpha() {
        bytes_per_pixel / usize::from(format.channel_count())
    } else {
        0
    };
    // Inspect original channel bytes so tiny nonzero HDR/16-bit colors remain
    // usable. Alpha is independent of whether the swapchain delivered color.
    let color_bytes = bytes_per_pixel - alpha_bytes;
    image
        .as_bytes()
        .chunks_exact(bytes_per_pixel)
        .all(|pixel| pixel[..color_bytes].iter().all(|byte| *byte == 0))
}

fn save_readback(pixels: image::DynamicImage, root: &Path, request: Request) -> WriterOutcome {
    if zero_color(&pixels) {
        return WriterOutcome::Blank(request);
    }
    let result = (|| -> Outcome {
        let config = request.config;
        let encoded = settings::encode(pixels, &config).map_err(|error| error.to_string())?;
        let candidate = config.folder(root).map_err(|error| error.to_string())?;
        fs::create_dir_all(candidate).map_err(|error| error.to_string())?;
        let folder = config.folder(root).map_err(|error| error.to_string())?;
        let path =
            write_new(&folder, config.format, &encoded.bytes).map_err(|error| error.to_string())?;
        Ok(SavedScreenshot {
            path,
            width: encoded.width,
            height: encoded.height,
        })
    })();
    WriterOutcome::Finished(result)
}

fn write_new(folder: &Path, format: Format, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?;
    for index in 0..16 {
        let path = folder.join(format!(
            "orenburg-{}-{}-{index}.{}",
            time.as_millis(),
            std::process::id(),
            format.extension()
        ));
        let mut file = match File::create_new(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Не удалось выбрать свободное имя снимка",
    ))
}
