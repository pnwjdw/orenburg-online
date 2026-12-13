//! Live application, Dear ImGui editor and debounced portable persistence.

use crate::client_input::InputRuntime;
use bevy::{
    prelude::*,
    window::{
        Monitor, MonitorSelection, OnMonitor, PresentMode, PrimaryMonitor, PrimaryWindow,
        VideoModeSelection, WindowMode,
    },
};
use bevy_input::InputSystems;
use dear_imgui_rs::{Condition, NumericFormat, SliderFlags, Ui, WindowFlags};
use oren_client::settings::{
    Antialiasing, DisplayMode, GraphicsPreset, GraphicsProfile, Settings, bundled_graphics,
    default_graphics, load_graphics,
};
use oren_persist::{DocumentSource, DocumentStore, FileStorage, StorageKey};
use serde::Deserialize;
use std::{
    error::Error,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    version: u16,
    title: String,
    display: String,
    resolution: String,
    mode: String,
    modes: [String; 3],
    vsync: String,
    unlimited: String,
    fps: String,
    controls: String,
    sensitivity: String,
    invert: String,
    fov: String,
    #[serde(default = "first_person_fov_label")]
    first_person_fov: String,
    reset: String,
    close: String,
    saved: String,
    recovered: String,
    chat: String,
    chat_font: String,
    chat_scale: String,
    chat_lines: String,
    chat_opacity: String,
    chat_timestamps: String,
    chat_fade: String,
    chat_fade_delay: String,
    chat_fade_duration: String,
}

fn first_person_fov_label() -> String {
    "Угол обзора от первого лица".to_owned()
}

impl Labels {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let labels: Self = ron::de::from_bytes(bytes).map_err(|error| error.to_string())?;
        let texts = [
            &labels.title,
            &labels.display,
            &labels.resolution,
            &labels.mode,
            &labels.vsync,
            &labels.unlimited,
            &labels.fps,
            &labels.controls,
            &labels.sensitivity,
            &labels.invert,
            &labels.fov,
            &labels.first_person_fov,
            &labels.reset,
            &labels.close,
            &labels.saved,
            &labels.recovered,
            &labels.chat,
            &labels.chat_font,
            &labels.chat_scale,
            &labels.chat_lines,
            &labels.chat_opacity,
            &labels.chat_timestamps,
            &labels.chat_fade,
            &labels.chat_fade_delay,
            &labels.chat_fade_duration,
            &labels.modes[0],
            &labels.modes[1],
            &labels.modes[2],
        ];
        if labels.version != 2
            || texts.iter().any(|text| {
                text.trim().is_empty()
                    || text.chars().count() > 256
                    || text.chars().any(char::is_control)
            })
        {
            return Err("Неверная таблица строк настроек".into());
        }
        Ok(labels)
    }
}

pub(crate) fn read_definition(path: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 1024 * 1024 {
        return Err("Определение больше 1 МиБ".into());
    }
    Ok(bytes)
}

#[derive(Resource)]
pub(crate) struct SettingsRuntime {
    current: Settings,
    defaults: Settings,
    applied: Option<Settings>,
    persisted: Option<Settings>,
    startup_save_gate: Option<Arc<AtomicBool>>,
    store: DocumentStore<FileStorage>,
    directory: PathBuf,
    data_directory: PathBuf,
    definitions: Option<[Vec<u8>; 2]>,
    next_reload: Instant,
    next_save: Instant,
    labels: Labels,
    sensitivity_format: NumericFormat<'static, f32>,
    last_reload_error: Option<String>,
    pub failure: Option<String>,
    pub recovered: bool,
    pub loaded_from: DocumentSource,
    pub targets: SettingsTargets,
    /// The four presets from `data/graphics-presets.ron`.
    graphics_presets: [GraphicsProfile; 4],
}

#[derive(Default)]
pub(crate) struct SettingsTargets {
    pub invert: Option<[f32; 2]>,
    pub reset: Option<[f32; 2]>,
    pub chat_header: Option<[f32; 2]>,
    pub chat_timestamps: Option<[f32; 2]>,
}

fn item_center(ui: &Ui) -> [f32; 2] {
    let (min, max) = ui.item_rect();
    [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5]
}

impl SettingsRuntime {
    pub fn load(directory: &Path, data_directory: &Path) -> Result<Self, Box<dyn Error>> {
        let bundled = Settings::bundled()?;
        let bundled_labels = Labels::decode(include_bytes!("../../../data/settings-ui.ru.ron"))?;
        let definitions = read_definitions(data_directory);
        let (defaults, labels, definitions) = match definitions {
            Ok((defaults, labels, bytes)) => (defaults, labels, Some(bytes)),
            Err(error) => {
                warn!("Настройки/defaults: {error}; используются встроенные определения");
                eprintln!("Настройки/defaults: {error}; используются встроенные определения");
                (bundled, bundled_labels, None)
            }
        };
        let mut store = DocumentStore::new(
            FileStorage::open(directory)?,
            StorageKey::new("settings.ron")?,
            1024 * 1024,
        );
        let loaded = store.load(defaults.clone(), Settings::decode);
        let recovered = loaded.source == DocumentSource::Backup || !loaded.diagnostics.is_empty();
        if recovered {
            record(
                directory,
                &format!(
                    "Восстановление {:?}: {}",
                    loaded.source,
                    loaded.diagnostics.join("; ")
                ),
            );
        }
        Ok(Self {
            current: loaded.value,
            defaults,
            applied: None,
            persisted: None,
            startup_save_gate: None,
            store,
            directory: directory.to_owned(),
            data_directory: data_directory.to_owned(),
            definitions,
            next_reload: Instant::now() + Duration::from_secs(1),
            next_save: Instant::now() + Duration::from_millis(300),
            labels,
            sensitivity_format: NumericFormat::new("%.5f")?,
            last_reload_error: None,
            failure: None,
            recovered,
            loaded_from: loaded.source,
            targets: SettingsTargets::default(),
            graphics_presets: load_graphics(&data_directory.join("graphics-presets.ron"))
                .or_else(|_| bundled_graphics())
                .unwrap_or([default_graphics(); 4]),
        })
    }

    /// The four graphics presets.
    pub(crate) fn graphics_presets(&self) -> &[GraphicsProfile; 4] {
        &self.graphics_presets
    }

    /// No settings file existed: this is the game's first launch here.
    pub(crate) fn first_launch(&self) -> bool {
        self.loaded_from == DocumentSource::Defaults
    }

    pub fn current(&self) -> &Settings {
        &self.current
    }

    pub fn replace(&mut self, candidate: Settings) -> Result<(), String> {
        candidate.validate()?;
        if self.current != candidate {
            self.current = candidate;
            self.next_save = Instant::now() + Duration::from_millis(300);
        }
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), String> {
        self.replace(self.defaults.clone())
    }

    /// Keep loading and applying settings while a startup attempt awaits its grant.
    pub(crate) fn set_startup_save_gate(&mut self, gate: Option<Arc<AtomicBool>>) {
        self.startup_save_gate = gate;
    }

    pub fn flush(&mut self) -> Result<(), String> {
        if self
            .startup_save_gate
            .as_ref()
            .is_some_and(|gate| !gate.load(Ordering::Acquire))
        {
            return Ok(());
        }
        if self.persisted.as_ref() == Some(&self.current) {
            return Ok(());
        }
        let bytes = self.current.encode()?;
        self.store
            .save(bytes, |bytes| Settings::decode(bytes).map(|_| ()))
            .map_err(|error| error.to_string())?;
        self.persisted = Some(self.current.clone());
        self.failure = None;
        Ok(())
    }

    fn poll_definitions(&mut self) {
        if !cfg!(debug_assertions) || Instant::now() < self.next_reload {
            return;
        }
        self.next_reload = Instant::now() + Duration::from_secs(1);
        match read_definitions(&self.data_directory) {
            Ok((defaults, labels, bytes)) => {
                self.last_reload_error = None;
                if self.definitions.as_ref() == Some(&bytes) {
                    return;
                }
                self.defaults = defaults;
                self.labels = labels;
                self.definitions = Some(bytes);
                record(
                    &self.directory,
                    "Определения настроек обновлены; текущий выбор игрока сохранён.",
                );
            }
            Err(error) => {
                let error = error.to_string();
                if self.last_reload_error.as_ref() == Some(&error) {
                    return;
                }
                record(
                    &self.directory,
                    &format!("Определения настроек отклонены: {error}"),
                );
                self.last_reload_error = Some(error);
            }
        }
    }

    pub fn draw(&mut self, ui: &Ui, open: &mut bool, look: (f32, bool)) {
        self.targets = SettingsTargets::default();
        if !*open {
            return;
        }
        let mut candidate = self.current.clone();
        let mut reset = false;
        let mut close = false;
        ui.window(format!("{}###settings", self.labels.title))
            .size([640.0, 500.0], Condition::FirstUseEver)
            .position([70.0, 75.0], Condition::FirstUseEver)
            .flags(WindowFlags::NO_COLLAPSE | WindowFlags::NO_SAVED_SETTINGS)
            .build(|| {
                ui.text(&self.labels.display);
                let resolutions = [
                    (960, 540),
                    (1280, 720),
                    (1600, 900),
                    (1920, 1080),
                    (2560, 1440),
                    (3840, 2160),
                ];
                let mut choices = vec![(candidate.display.width, candidate.display.height)];
                for resolution in resolutions {
                    if !choices.contains(&resolution) {
                        choices.push(resolution);
                    }
                }
                let names: Vec<_> = choices.iter().map(|(w, h)| format!("{w} × {h}")).collect();
                let mut resolution = 0;
                if ui.combo_simple_string(&self.labels.resolution, &mut resolution, &names)
                    && let Some((width, height)) = choices.get(resolution)
                {
                    candidate.display.width = *width;
                    candidate.display.height = *height;
                }
                let mut mode = match candidate.display.mode {
                    DisplayMode::Windowed => 0,
                    DisplayMode::Borderless => 1,
                    DisplayMode::Fullscreen => 2,
                };
                if ui.combo_simple_string(&self.labels.mode, &mut mode, &self.labels.modes) {
                    candidate.display.mode = match mode {
                        1 => DisplayMode::Borderless,
                        2 => DisplayMode::Fullscreen,
                        _ => DisplayMode::Windowed,
                    };
                }
                ui.checkbox(&self.labels.vsync, &mut candidate.display.vsync);
                let mut unlimited = candidate.display.fps_limit == 0;
                if ui.checkbox(&self.labels.unlimited, &mut unlimited) {
                    candidate.display.fps_limit = if unlimited { 0 } else { 60 };
                }
                if !unlimited {
                    ui.slider(&self.labels.fps, 30, 360, &mut candidate.display.fps_limit);
                }
                ui.separator();
                ui.text(&self.labels.controls);
                let mut sensitivity = candidate.controls.look_sensitivity.unwrap_or(look.0);
                if ui
                    .slider_config(&self.labels.sensitivity, 0.00001, 0.1)
                    .display_format(self.sensitivity_format.borrowed())
                    .flags(SliderFlags::LOGARITHMIC)
                    .build(&mut sensitivity)
                {
                    candidate.controls.look_sensitivity = Some(sensitivity);
                }
                let mut inverted = candidate.controls.invert_y.unwrap_or(look.1);
                if ui.checkbox(&self.labels.invert, &mut inverted) {
                    candidate.controls.invert_y = Some(inverted);
                }
                self.targets.invert = Some(item_center(ui));
                ui.same_line();
                ui.checkbox("Подсказки действий", &mut candidate.action_hints);
                ui.slider_f32(
                    &self.labels.fov,
                    &mut candidate.camera.fov_degrees,
                    60.0,
                    110.0,
                );
                ui.slider_f32(
                    &self.labels.first_person_fov,
                    &mut candidate.camera.first_person_fov_degrees,
                    60.0,
                    110.0,
                );
                ui.separator();
                let expanded =
                    ui.collapsing_header(&self.labels.chat, dear_imgui_rs::TreeNodeFlags::empty());
                self.targets.chat_header = Some(item_center(ui));
                if expanded {
                    ui.slider_f32(
                        &self.labels.chat_font,
                        &mut candidate.chat.font_size,
                        12.0,
                        32.0,
                    );
                    ui.slider_f32(
                        &self.labels.chat_scale,
                        &mut candidate.chat.scale,
                        0.75,
                        2.0,
                    );
                    ui.slider(
                        &self.labels.chat_lines,
                        5,
                        25,
                        &mut candidate.chat.visible_lines,
                    );
                    ui.slider_f32(
                        &self.labels.chat_opacity,
                        &mut candidate.chat.opacity,
                        0.0,
                        1.0,
                    );
                    ui.checkbox(&self.labels.chat_timestamps, &mut candidate.chat.timestamps);
                    self.targets.chat_timestamps = Some(item_center(ui));
                    ui.checkbox(&self.labels.chat_fade, &mut candidate.chat.fade_enabled);
                    if candidate.chat.fade_enabled {
                        ui.slider_f32(
                            &self.labels.chat_fade_delay,
                            &mut candidate.chat.fade_delay_seconds,
                            0.0,
                            300.0,
                        );
                        ui.slider_f32(
                            &self.labels.chat_fade_duration,
                            &mut candidate.chat.fade_duration_seconds,
                            0.1,
                            60.0,
                        );
                    }
                }
                if ui.collapsing_header("Звук", dear_imgui_rs::TreeNodeFlags::empty()) {
                    for (label, gain) in [
                        ("Общая громкость", &mut candidate.audio.master),
                        ("Эффекты", &mut candidate.audio.effects),
                        ("Транспорт", &mut candidate.audio.vehicles),
                        ("Окружение", &mut candidate.audio.ambience),
                        ("Интерфейс", &mut candidate.audio.interface),
                    ] {
                        ui.slider_f32(label, gain, 0.0, 1.0);
                    }
                }
                if ui.collapsing_header("Графика", dear_imgui_rs::TreeNodeFlags::empty()) {
                    graphics_section(ui, &mut candidate.graphics, &self.graphics_presets);
                }
                ui.text_wrapped(&self.labels.saved);
                if self.recovered {
                    ui.text_wrapped(&self.labels.recovered);
                }
                if let Some(error) = &self.failure {
                    ui.text_wrapped(error);
                }
                reset = ui.button(&self.labels.reset);
                self.targets.reset = Some(item_center(ui));
                ui.same_line();
                close = ui.button(&self.labels.close);
            });
        let result = if reset {
            self.reset()
        } else {
            self.replace(candidate)
        };
        if let Err(error) = result {
            self.failure = Some(error);
        }
        if close {
            *open = false;
        }
    }
}

impl Drop for SettingsRuntime {
    fn drop(&mut self) {
        if let Err(error) = self.flush() {
            record(
                &self.directory,
                &format!("Ошибка сохранения при выходе: {error}"),
            );
        }
    }
}

type LoadedDefinitions = (Settings, Labels, [Vec<u8>; 2]);

fn read_definitions(directory: &Path) -> Result<LoadedDefinitions, Box<dyn Error>> {
    let bytes = [
        read_definition(&directory.join("settings.ron"))?,
        read_definition(&directory.join("settings-ui.ru.ron"))?,
    ];
    Ok((
        Settings::decode(&bytes[0])?,
        Labels::decode(&bytes[1])?,
        bytes,
    ))
}

fn record(directory: &Path, text: &str) {
    use std::io::Write;
    if tracing::dispatcher::has_been_set() {
        warn!("Настройки: {text}");
        return;
    }
    eprintln!("Настройки: {text}");
    let result = (|| -> std::io::Result<()> {
        let logs = directory.join("logs");
        fs::create_dir_all(&logs)?;
        let path = logs.join("settings.log");
        if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 256 * 1024) {
            fs::File::create(&path)?;
        }
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?,
            "{text}"
        )
    })();
    if let Err(error) = result {
        eprintln!("Журнал настроек: {error}");
    }
}

// Retakes select a physical window for this process only. The user document
// still owns normal graphics settings and is never edited by the retake.
#[derive(Resource)]
pub(crate) struct RetakeWindow(pub(crate) UVec2);

pub(crate) struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FrameLimiter>()
            .add_systems(PreUpdate, apply_live.before(InputSystems))
            .add_systems(Update, apply_graphics)
            .add_systems(Last, (save_settings, limit_frames).chain());
    }
}

fn apply_live(
    mut settings: ResMut<SettingsRuntime>,
    mut input: ResMut<InputRuntime>,
    mut windows: Query<(&mut Window, Option<&OnMonitor>), With<PrimaryWindow>>,
    monitors: Query<(Entity, &Monitor, Has<PrimaryMonitor>)>,
    retake_window: Option<Res<RetakeWindow>>,
    mut cameras: Query<
        (&mut Projection, Ref<Camera3d>),
        Without<crate::vehicle_gallery::GalleryCamera>,
    >,
) {
    settings.poll_definitions();
    let candidate = settings.current.clone();
    let window_added = windows
        .single_mut()
        .is_ok_and(|(window, _)| window.is_added());
    if settings.applied.as_ref() != Some(&candidate) || window_added {
        if let Err(error) = input.apply_controls(&candidate.controls) {
            settings.failure = Some(error);
            return;
        }
        if let Err(error) = input.apply_chat_settings(&candidate.chat) {
            settings.failure = Some(error);
            return;
        }
        input.action_hints = candidate.action_hints;
        let display_changed = settings
            .applied
            .as_ref()
            .is_none_or(|old| old.display != candidate.display)
            || window_added;
        if display_changed && let Ok((mut window, on_monitor)) = windows.single_mut() {
            let (width, height, mode) = retake_window.as_deref().map_or(
                (
                    candidate.display.width,
                    candidate.display.height,
                    candidate.display.mode,
                ),
                |retake| (retake.0.x, retake.0.y, DisplayMode::Windowed),
            );
            window.resolution.set_physical_resolution(width, height);
            window.present_mode = if candidate.display.vsync {
                PresentMode::AutoVsync
            } else {
                PresentMode::AutoNoVsync
            };
            window.mode = match mode {
                DisplayMode::Windowed => WindowMode::Windowed,
                DisplayMode::Borderless => {
                    WindowMode::BorderlessFullscreen(MonitorSelection::Current)
                }
                DisplayMode::Fullscreen => {
                    let monitor = on_monitor
                        .and_then(|on| monitors.get(on.0).ok())
                        .or_else(|| monitors.iter().find(|(_, _, primary)| *primary))
                        .or_else(|| monitors.iter().next());
                    let video = monitor
                        .and_then(|(_, monitor, _)| {
                            monitor
                                .video_modes
                                .iter()
                                .filter(|mode| {
                                    mode.physical_size
                                        == UVec2::new(
                                            candidate.display.width,
                                            candidate.display.height,
                                        )
                                })
                                .max_by_key(|mode| mode.refresh_rate_millihertz)
                        })
                        .copied();
                    if let Some(video) = video {
                        WindowMode::Fullscreen(
                            MonitorSelection::Current,
                            VideoModeSelection::Specific(video),
                        )
                    } else {
                        record(
                            &settings.directory,
                            "Запрошенное полноэкранное разрешение недоступно; используется текущий режим монитора.",
                        );
                        WindowMode::Fullscreen(
                            MonitorSelection::Current,
                            VideoModeSelection::Current,
                        )
                    }
                }
            };
        }
    }
    let camera_changed = settings
        .applied
        .as_ref()
        .is_none_or(|old| old.camera != candidate.camera);
    for (mut projection, camera) in &mut cameras {
        if (camera_changed || camera.is_added())
            && let Projection::Perspective(perspective) = &mut *projection
        {
            perspective.fov = candidate.camera.fov_degrees.to_radians();
        }
    }
    settings.applied = Some(candidate);
}

/// Graphics part of the settings window: a preset, then every option on its
/// own. Any change away from a preset shows «Свои».
fn graphics_section(ui: &Ui, graphics: &mut GraphicsProfile, presets: &[GraphicsProfile; 4]) {
    let mut names: Vec<&str> = GraphicsPreset::ALL
        .iter()
        .map(|preset| preset.label())
        .collect();
    names.push("Свои");
    let mut chosen = graphics
        .preset_of(presets)
        .map_or(4, |preset| preset as usize);
    if ui.combo_simple_string("Пресет", &mut chosen, &names)
        && let Some(profile) = presets.get(chosen)
    {
        *graphics = *profile;
    }
    ui.slider_f32(
        "Дальность прорисовки, м",
        &mut graphics.draw_distance_m,
        300.0,
        5_000.0,
    );
    let modes: Vec<&str> = Antialiasing::ALL.iter().map(|mode| mode.label()).collect();
    let mut mode = Antialiasing::ALL
        .iter()
        .position(|mode| *mode == graphics.antialiasing)
        .unwrap_or(0);
    if ui.combo_simple_string("Сглаживание", &mut mode, &modes)
        && let Some(mode) = Antialiasing::ALL.get(mode)
    {
        graphics.antialiasing = *mode;
    }
    ui.checkbox("SSAO (затенение в складках)", &mut graphics.ssao);
    if graphics.ssao && !graphics.effective_ssao() {
        ui.text_disabled("SSAO не работает вместе с MSAA");
    }
    ui.checkbox("Блум и ореолы фонарей", &mut graphics.bloom);
    ui.checkbox("Туман и дымка", &mut graphics.fog);
    ui.checkbox("Размытие в движении", &mut graphics.motion_blur);
    ui.checkbox("Тени", &mut graphics.shadows);
    if graphics.shadows {
        let sizes = [512, 1024, 2048, 4096];
        let quality = ["Низкое", "Среднее", "Высокое", "Ультра"];
        let mut size = sizes
            .iter()
            .position(|size| *size == graphics.shadow_map_size)
            .unwrap_or(2);
        if ui.combo_simple_string("Качество теней", &mut size, &quality)
            && let Some(size) = sizes.get(size)
        {
            graphics.shadow_map_size = *size;
        }
        ui.slider_f32(
            "Дальность теней, м",
            &mut graphics.shadow_distance_m,
            20.0,
            400.0,
        );
        let mut cascades = i32::try_from(graphics.shadow_cascades).unwrap_or(4);
        if ui.slider("Каскады теней", 1, 4, &mut cascades) {
            graphics.shadow_cascades = usize::try_from(cascades.clamp(1, 4)).unwrap_or(4);
        }
    }
    let mut lamps = i32::from(graphics.headlight_cars);
    if ui.slider("Машин со светом фар", 0, 8, &mut lamps) {
        graphics.headlight_cars = u8::try_from(lamps.clamp(0, 8)).unwrap_or(4);
    }
    graphics.draw_distance_m = graphics.draw_distance_m.clamp(300.0, 5_000.0);
    graphics.shadow_distance_m = graphics
        .shadow_distance_m
        .clamp(20.0, 400.0)
        .min(graphics.draw_distance_m);
}

/// Put the current graphics profile on the camera, sun and lamps: all of it
/// when the settings change, and on cameras and suns that just appeared.
fn apply_graphics(
    mut commands: Commands,
    settings: Res<SettingsRuntime>,
    mut last: Local<Option<GraphicsProfile>>,
    mut cameras: crate::graphics_view::Cameras,
    mut suns: crate::graphics_view::Suns,
) {
    let profile = settings.current.graphics;
    let changed = *last != Some(profile);
    crate::graphics_view::apply_all(&mut commands, &mut cameras, &mut suns, &profile, !changed);
    *last = Some(profile);
}

fn save_settings(mut settings: ResMut<SettingsRuntime>, mut exit: MessageReader<AppExit>) {
    let exiting = exit.read().next().is_some();
    if (exiting || Instant::now() >= settings.next_save)
        && let Err(error) = settings.flush()
    {
        if settings.failure.as_ref() != Some(&error) {
            record(&settings.directory, &error);
        }
        settings.failure = Some(error);
        settings.next_save = Instant::now() + Duration::from_secs(1);
    }
}

#[derive(Resource, Default)]
struct FrameLimiter {
    previous: Option<Instant>,
    limit: u16,
}

fn limit_frames(settings: Res<SettingsRuntime>, mut limiter: ResMut<FrameLimiter>) {
    let limit = settings.current.display.fps_limit;
    if limit == 0 {
        limiter.previous = None;
        limiter.limit = 0;
        return;
    }
    let interval = Duration::from_secs_f64(1.0 / f64::from(limit));
    if limiter.limit == limit
        && let Some(previous) = limiter.previous
    {
        let remaining = interval.saturating_sub(previous.elapsed());
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
    }
    limiter.previous = Some(Instant::now());
    limiter.limit = limit;
}
