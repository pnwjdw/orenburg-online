//! Ввод с клавиатуры и мыши, меню и отправка команд на сервер.

use crate::{
    arena_view::{MAX_ORBIT_DISTANCE, MIN_ORBIT_DISTANCE, ORBIT_OFFSET, free_camera},
    chat_view::{EditorCallbacks, Palette},
};
use crate::{bridge::EmbeddedBridge, replication::ClientWorld};
use bevy::{
    prelude::*,
    window::{CursorGrabMode, CursorOptions, PrimaryWindow, WindowFocused},
};
use bevy_input::{
    ButtonState, InputSystems,
    keyboard::{KeyCode, KeyboardFocusLost, KeyboardInput},
    mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
};
use dear_imgui_bevy::{ImguiAppExt, input::ImguiInputCapture};
use dear_imgui_rs::{
    Condition, InputTextCallback, ListClipper, StyleColor, StyleVar, Ui, WindowFlags,
};
use oren_chat::{
    sim::CommandCatalog,
    view::{Completion, InputHistory},
};
use oren_client::input::{
    Action, BindingsDefinition, ControlContext, InputRouter, PhysicalButton, UiCapture,
};
use oren_client::settings::{ChatSettings, ControlSettings};
use oren_shared::{ClientMessage, InputEdges, NetId, PlayerInput, VehicleAction, VehicleInput};
use serde::Deserialize;
use std::{
    collections::VecDeque,
    error::Error,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod credits;
mod help;
mod hud;

pub(crate) fn menu_button(ui: &Ui, label: impl AsRef<str>) -> bool {
    ui.button_with_size(label, [ui.content_region_avail()[0].max(1.0), 0.0])
}

fn pause_menu_layout(viewport: [f32; 2], row_height: f32) -> ([f32; 2], [f32; 2]) {
    let width = 360.0_f32.min((viewport[0] - 24.0).max(1.0));
    // Если меню не помещается по высоте, ImGui добавит прокрутку.
    let height = (11.0 * row_height + 20.0).min((viewport[1] - 24.0).max(1.0));
    (
        [(viewport[0] - width) * 0.5, (viewport[1] - height) * 0.5],
        [width, height],
    )
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct LookDefinition {
    version: u16,
    look_sensitivity: f32,
    invert_y: bool,
    pitch_limit: f32,
}

#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    version: u16,
    chat_title: String,
    chat_hint: String,
    menu_title: String,
    skin: String,
    resume: String,
    settings: String,
    quit: String,
    input_error: String,
    recovery: String,
    recovery_data: String,
    recovery_font: String,
    fps_title: String,
    fps_value: String,
    frame_time: String,
}

#[derive(Clone)]
struct InputData {
    bindings: BindingsDefinition,
    look: LookDefinition,
    labels: Labels,
    catalog: CommandCatalog,
    palette: Palette,
    runtime_labels: crate::runtime_text::Labels,
}

#[derive(Clone, PartialEq, Eq)]
struct InputFiles([String; 6]);

impl InputFiles {
    fn read(directory: &Path) -> Result<Self, Box<dyn Error>> {
        let read = |name: &str| -> Result<String, Box<dyn Error>> {
            let mut text = String::new();
            fs::File::open(directory.join(name))?
                .take(1024 * 1024 + 1)
                .read_to_string(&mut text)?;
            if text.len() > 1024 * 1024 {
                return Err(format!("{name}: файл больше 1 МиБ").into());
            }
            Ok(text)
        };
        Ok(Self([
            read("bindings.ron")?,
            read("input.ron")?,
            read("input-ui.ru.ron")?,
            read("commands.ron")?,
            read("chat-view.ron")?,
            read("runtime-ui.ru.ron")?,
        ]))
    }
    fn parse(&self) -> Result<InputData, Box<dyn Error>> {
        InputData::parse(
            &self.0[0], &self.0[1], &self.0[2], &self.0[3], &self.0[4], &self.0[5],
        )
    }
}

#[derive(Clone)]
struct InputWatcher {
    directory: PathBuf,
    previous: Option<InputFiles>,
    last_error: Option<String>,
    next_check: Instant,
}

impl InputWatcher {
    fn poll(&mut self) -> Option<Result<InputData, String>> {
        let now = Instant::now();
        if now < self.next_check {
            return None;
        }
        self.next_check = now + Duration::from_secs(1);
        let result = match InputFiles::read(&self.directory) {
            Ok(files) => {
                if self.previous.as_ref() == Some(&files) {
                    self.last_error = None;
                    return None;
                }
                let result = files.parse().map_err(|error| error.to_string());
                self.previous = Some(files);
                result
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = &result {
            if self.last_error.as_ref() == Some(error) {
                return None;
            }
            self.last_error = Some(error.clone());
        } else {
            self.last_error = None;
        }
        Some(result)
    }

    fn record(&self, message: &str) {
        warn!("Ввод/reload: {message}");
        if tracing::dispatcher::has_been_set() {
            return;
        }
        let result = (|| -> std::io::Result<()> {
            let logs = self
                .directory
                .parent()
                .unwrap_or(Path::new("."))
                .join("userdata/logs");
            fs::create_dir_all(&logs)?;
            let path = logs.join("input-reload.log");
            if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 256 * 1024) {
                fs::File::create(&path)?;
            }
            writeln!(
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?,
                "{message}"
            )
        })();
        if let Err(error) = result {
            eprintln!("Не удалось записать журнал ввода: {error}");
        }
    }
}

impl InputData {
    fn parse(
        bindings: &str,
        look: &str,
        labels: &str,
        commands: &str,
        palette: &str,
        runtime_labels: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let data = Self {
            bindings: BindingsDefinition::from_ron(bindings)?,
            look: ron::from_str(look)?,
            labels: ron::from_str(labels)?,
            catalog: oren_sim::SimulationData::command_catalog(commands)?,
            palette: Palette::parse(palette)?,
            runtime_labels: crate::runtime_text::Labels::parse(runtime_labels)?,
        };
        if data.look.version != 1
            || !data.look.look_sensitivity.is_finite()
            || !(0.00001..=0.1).contains(&data.look.look_sensitivity)
            || !data.look.pitch_limit.is_finite()
            || !(0.1..=1.56).contains(&data.look.pitch_limit)
            || data.labels.version != 2
            || [
                &data.labels.chat_title,
                &data.labels.chat_hint,
                &data.labels.menu_title,
                &data.labels.skin,
                &data.labels.resume,
                &data.labels.settings,
                &data.labels.quit,
                &data.labels.input_error,
                &data.labels.recovery,
                &data.labels.recovery_data,
                &data.labels.recovery_font,
                &data.labels.fps_title,
                &data.labels.fps_value,
                &data.labels.frame_time,
            ]
            .iter()
            .any(|text| {
                text.trim().is_empty()
                    || text.chars().count() > 256
                    || text.chars().any(char::is_control)
            })
            || !data.labels.fps_value.contains("{fps}")
            || !data.labels.frame_time.contains("{ms}")
        {
            return Err("Некорректные параметры ввода/таблица строк".into());
        }
        Ok(data)
    }

    fn bundled() -> Result<Self, Box<dyn Error>> {
        Self::parse(
            include_str!("../../../data/bindings.ron"),
            include_str!("../../../data/input.ron"),
            include_str!("../../../data/input-ui.ru.ron"),
            include_str!("../../../data/commands.ron"),
            include_str!("../../../data/chat-view.ron"),
            include_str!("../../../data/runtime-ui.ru.ron"),
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum VehicleCameraDistance {
    Near,
    #[default]
    Medium,
    Far,
    Cabin(crate::arena_view::first_person::cabin::CabinSeatKey),
}

impl VehicleCameraDistance {
    pub(crate) fn next(
        self,
        seat: Option<crate::arena_view::first_person::cabin::CabinSeatKey>,
    ) -> Self {
        match self {
            Self::Near => Self::Medium,
            Self::Medium => Self::Far,
            Self::Far => seat.map_or(Self::Near, Self::Cabin),
            Self::Cabin(_) => Self::Near,
        }
    }
}

#[derive(Clone, Resource)]
pub(crate) struct InputRuntime {
    skin_query: String,
    pub router: InputRouter,
    pub chat_open: bool,
    pub menu_open: bool,
    credits_open: bool,
    pub settings_open: bool,
    pub screenshot_open: bool,
    pub map_open: bool,
    pub gallery_open: bool,
    help_open: bool,
    pub(crate) action_hints: bool,
    hud_hidden: bool,
    chat_buffer: String,
    focus_chat: bool,
    editor_selection: bool,
    pub input_history: InputHistory,
    completion: Completion,
    chat_options: ChatSettings,
    chat_last_activity: Instant,
    pub view_yaw: f32,
    pub view_pitch: f32,
    pub(crate) orbit_distance: f32,
    eye_view: bool,
    vehicle_camera_distance: VehicleCameraDistance,
    vehicle_mouse_look: ([f32; 2], bool),
    free_camera_active: bool,
    free_camera_input: free_camera::FlightInput,
    pending_free_camera: bool,
    pending_appearance: bool,
    pub last_sent: Option<PlayerInput>,
    pub last_sequence: Option<u64>,
    pub failure: Option<String>,
    data: InputData,
    overrides: ControlSettings,
    focused: bool,
    window: Option<Entity>,
    viewport: [f32; 2],
    next_send: Instant,
    pending_edges: InputEdges,
    pending_screenshot: bool,
    vehicle_actions: VecDeque<VehicleAction>,
    last_vehicle_input: Option<VehicleInput>,
    watcher: Option<InputWatcher>,
}

impl InputRuntime {
    pub(crate) fn first_person_requested(&self) -> bool {
        self.eye_view && !self.modal()
    }

    fn on_foot_view_change(&mut self, cycle: bool, scroll: f32) {
        if cycle {
            self.eye_view = !self.eye_view;
            return;
        }
        if scroll == 0.0 || (self.eye_view && scroll > 0.0) {
            return;
        }
        let base = if self.eye_view {
            MIN_ORBIT_DISTANCE
        } else {
            self.orbit_distance
        };
        let distance = base * 1.2_f32.powf(-scroll);
        self.orbit_distance = distance.clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        self.eye_view = scroll > 0.0 && distance <= MIN_ORBIT_DISTANCE;
    }

    pub(crate) fn vehicle_camera(&self) -> (VehicleCameraDistance, bool) {
        (
            self.vehicle_camera_distance,
            self.router.held(Action::LookBack),
        )
    }

    pub(crate) fn cabin_camera_requested(
        &self,
    ) -> Option<crate::arena_view::first_person::cabin::CabinSeatKey> {
        match self.vehicle_camera_distance {
            VehicleCameraDistance::Cabin(seat) if !self.modal() => Some(seat),
            _ => None,
        }
    }

    pub(crate) fn vehicle_mouse_look(&self) -> ([f32; 2], bool) {
        self.vehicle_mouse_look
    }

    pub(crate) fn free_camera_input(&self) -> free_camera::FlightInput {
        self.free_camera_input
    }

    pub(crate) fn take_appearance_press(&mut self) -> bool {
        std::mem::take(&mut self.pending_appearance)
    }

    pub(crate) fn scene_labels(&self) -> &crate::runtime_text::Labels {
        &self.data.runtime_labels
    }

    fn new(data: InputData) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            router: InputRouter::new(data.bindings.clone())?,
            chat_open: false,
            menu_open: false,
            credits_open: false,
            settings_open: false,
            screenshot_open: false,
            map_open: false,
            gallery_open: false,
            help_open: false,
            action_hints: true,
            hud_hidden: false,
            chat_buffer: String::new(),
            focus_chat: false,
            editor_selection: false,
            input_history: InputHistory::default(),
            completion: Completion::default(),
            chat_options: ChatSettings::bundled()?,
            chat_last_activity: Instant::now(),
            view_yaw: 0.0,
            view_pitch: 0.0,
            orbit_distance: ORBIT_OFFSET.length(),
            eye_view: false,
            vehicle_camera_distance: VehicleCameraDistance::default(),
            vehicle_mouse_look: ([0.0; 2], false),
            free_camera_active: false,
            free_camera_input: free_camera::FlightInput::default(),
            pending_free_camera: false,
            pending_appearance: false,
            last_sent: None,
            skin_query: String::new(),
            last_sequence: None,
            failure: None,
            data,
            overrides: ControlSettings {
                look_sensitivity: None,
                invert_y: None,
                bindings: None,
            },
            focused: true,
            window: None,
            viewport: [1280.0, 720.0],
            next_send: Instant::now(),
            pending_edges: InputEdges::default(),
            pending_screenshot: false,
            vehicle_actions: VecDeque::new(),
            last_vehicle_input: None,
            watcher: None,
        })
    }

    pub(crate) fn modal(&self) -> bool {
        self.chat_open
            || self.menu_open
            || self.settings_open
            || self.screenshot_open
            || self.map_open
            || self.gallery_open
            || self.help_open
    }

    fn capture(&self, backend: Option<&ImguiInputCapture>) -> UiCapture {
        let modal = self.modal();
        UiCapture {
            keyboard: modal || backend.is_some_and(ImguiInputCapture::wants_keyboard_input),
            mouse: modal || backend.is_some_and(ImguiInputCapture::wants_pointer_input),
        }
    }

    fn capture_for_key(&self, backend: Option<&ImguiInputCapture>, key: KeyCode) -> UiCapture {
        let mut capture = self.capture(backend);
        let shortcut = if self.gallery_open {
            Some(Action::Screenshot)
        } else if self.map_open {
            Some(Action::Map)
        } else {
            None
        };
        if !self.chat_open
            && !self.menu_open
            && !self.settings_open
            && !self.screenshot_open
            && !self.help_open
            && self.active_bindings().bindings.iter().any(|binding| {
                Some(binding.action) == shortcut
                    && binding.context == ControlContext::Global
                    && binding.button == PhysicalButton::Key(key)
                    && binding.modifiers.is_empty()
            })
        {
            capture.keyboard = false;
        }
        capture
    }

    fn clear_captured_edges(&mut self, capture: UiCapture) {
        if capture.keyboard {
            self.pending_edges.jump = false;
            self.pending_edges.reload = false;
            self.pending_edges.interact = false;
        }
        if capture.mouse {
            self.pending_edges.fire = false;
        }
    }

    fn poll_definitions(&mut self) {
        let result = self.watcher.as_mut().and_then(InputWatcher::poll);
        let Some(result) = result else {
            return;
        };
        let message = match result {
            Ok(data) => {
                if self.overrides.bindings.is_none() && data.bindings != self.data.bindings {
                    if let Err(error) = self.router.replace_bindings(data.bindings.clone()) {
                        if let Some(watcher) = self.watcher.as_ref() {
                            watcher.record(&format!("Привязки отклонены: {error}"));
                        }
                        return;
                    }
                    self.pending_edges = InputEdges::default();
                }
                self.view_pitch = self
                    .view_pitch
                    .clamp(-data.look.pitch_limit, data.look.pitch_limit);
                self.data = data;
                "Определения ввода обновлены; состояние редактора и камеры сохранено.".to_owned()
            }
            Err(error) => {
                format!("Повреждённые определения ввода отклонены; действующие сохранены: {error}")
            }
        };
        if let Some(watcher) = self.watcher.as_ref() {
            watcher.record(&message);
        }
    }

    pub fn draw(
        &mut self,
        ui: &Ui,
        world: &mut ClientWorld,
        bridge: &mut EmbeddedBridge,
        gallery_menu: impl FnOnce(&Ui) -> bool,
    ) {
        if self.chat_visible() {
            self.draw_chat(ui, world, bridge);
        }
        if self.menu_open && !self.help_open {
            if self.credits_open {
                self.draw_credits(ui);
            } else {
                self.draw_menu(ui, world, bridge, gallery_menu);
            }
        }
        if let Some(error) = self.failure.as_ref() {
            ui.window(&self.data.labels.input_error)
                .build(|| ui.text_wrapped(error));
        }
    }

    pub(crate) fn hud_visible(&self) -> bool {
        !self.hud_hidden
    }

    /// Add an authoritative recoil kick to the view, radians (pitch up, yaw right).
    pub(crate) fn add_view_kick(&mut self, pitch: f32, yaw: f32) {
        if !(pitch.is_finite() && yaw.is_finite()) || (pitch == 0.0 && yaw == 0.0) {
            return;
        }
        let limit = self.data.look.pitch_limit;
        self.view_pitch = (self.view_pitch + pitch).clamp(-limit, limit);
        // Mouse right lowers the yaw, so a kick to the right does too.
        self.view_yaw = (self.view_yaw - yaw).rem_euclid(std::f32::consts::TAU);
    }

    /// The aim button is held and no window owns the input.
    pub(crate) fn aiming(&self) -> bool {
        !self.modal() && self.router.held(Action::Aim)
    }

    fn chat_visible(&self) -> bool {
        self.hud_visible() || self.chat_open
    }

    fn draw_chat(&mut self, ui: &Ui, world: &mut ClientWorld, bridge: &mut EmbeddedBridge) {
        if !self.chat_open && world.chat.entries().next().is_none() {
            return;
        }
        if self.focused && !self.menu_open && !self.settings_open && !self.help_open {
            if ui.is_key_pressed(dear_imgui_rs::Key::PageUp) {
                world
                    .chat
                    .older(usize::from(self.chat_options.visible_lines));
                self.chat_last_activity = Instant::now();
            }
            if ui.is_key_pressed(dear_imgui_rs::Key::PageDown) {
                world
                    .chat
                    .newer(usize::from(self.chat_options.visible_lines));
                self.chat_last_activity = Instant::now();
            }
        }
        let flags = WindowFlags::NO_MOVE
            | WindowFlags::NO_RESIZE
            | WindowFlags::NO_COLLAPSE
            | WindowFlags::NO_SAVED_SETTINGS;
        let chat_flags = if self.chat_open {
            flags
        } else {
            flags | WindowFlags::NO_INPUTS | WindowFlags::NO_TITLE_BAR
        };
        let recent = world
            .chat
            .entries()
            .next_back()
            .map_or(self.chat_last_activity, |entry| {
                entry.received.max(self.chat_last_activity)
            });
        let chat_alpha = crate::chat_view::fade_alpha(
            &self.chat_options,
            Instant::now().saturating_duration_since(recent),
            self.chat_open || self.settings_open,
        );
        let _font =
            ui.push_font_with_size(None, self.chat_options.font_size * self.chat_options.scale);
        let font_size = ui.current_font_size();
        let _style = ui.push_style_var(dear_imgui_rs::StyleVar::Alpha(chat_alpha));
        let rows = usize::from(self.chat_options.visible_lines);
        let history_height =
            (rows as f32 * (font_size + 7.0)).min((self.viewport[1] - 160.0).max(100.0));
        let width = (600.0 * self.chat_options.scale)
            .min(self.viewport[0] - 40.)
            .max(240.);
        let [width, history_height] = if self.chat_open {
            [width, history_height]
        } else {
            let prefix = if self.chat_options.timestamps {
                ui.calc_text_size("[00:00:00]  ")[0]
            } else {
                0.
            };
            crate::chat_view::transcript_size(
                [width, history_height],
                font_size + 7.,
                2. * ui.clone_style().window_padding()[0] + 8. + prefix,
                world
                    .chat
                    .page(rows)
                    .map(|entry| ui.calc_text_size(&entry.text)[0]),
            )
        };
        ui.window(format!("{}###chat", self.data.labels.chat_title))
            .position([20.0, 20.0], Condition::Always)
            .size(
                [
                    width,
                    history_height
                        + if self.chat_open {
                            110.0
                        } else {
                            2. * ui.clone_style().window_padding()[1]
                        },
                ],
                Condition::Always,
            )
            .flags(chat_flags)
            .bg_alpha(self.chat_options.opacity * chat_alpha)
            .build(|| {
                ui.child_window("##chat-lines")
                    .size([0.0, history_height])
                    .flags(
                        WindowFlags::NO_SCROLL_WITH_MOUSE
                            | if self.chat_open {
                                WindowFlags::empty()
                            } else {
                                WindowFlags::NO_INPUTS
                            },
                    )
                    .build(ui, || {
                        let width = ui.content_region_avail()[0].max(1.0);
                        for entry in world.chat.page(rows) {
                            let text = if self.chat_options.timestamps {
                                oren_chat::view::timestamp(entry.time)
                                    .map(|prefix| format!("{prefix} {}", entry.text))
                                    .unwrap_or_else(|_| entry.text.clone())
                            } else {
                                entry.text.clone()
                            };
                            crate::chat_view::draw_rich(
                                ui,
                                &text,
                                self.data.palette.color(entry.kind),
                                width,
                                chat_alpha,
                            );
                        }
                        if world.chat.offset() == 0 {
                            ui.set_scroll_here_y(1.0);
                        }
                    });
                if self.chat_open {
                    ui.separator();
                    if self.focus_chat {
                        ui.set_window_focus(Some(&format!(
                            "{}###chat",
                            self.data.labels.chat_title
                        )));
                        ui.set_keyboard_focus_here();
                        self.focus_chat = false;
                    }
                    let submitted = ui
                        .input_text("##chat-input", &mut self.chat_buffer)
                        .enter_returns_true(true)
                        .callback_flags(
                            InputTextCallback::HISTORY
                                | InputTextCallback::COMPLETION
                                | InputTextCallback::CHAR_FILTER
                                | InputTextCallback::ALWAYS,
                        )
                        .callback(EditorCallbacks {
                            history: &mut self.input_history,
                            completion: &mut self.completion,
                            catalog: &self.data.catalog,
                            permission: world
                                .identity
                                .as_ref()
                                .map_or(oren_shared::Permission::Player, |identity| {
                                    identity.permission
                                }),
                            selection: &mut self.editor_selection,
                        })
                        .build();
                    if let Some((boundary, _)) = self.chat_buffer.char_indices().nth(144) {
                        self.chat_buffer.truncate(boundary);
                    }
                    if let Some(name) = self
                        .chat_buffer
                        .strip_prefix('/')
                        .and_then(|rest| rest.split_whitespace().next())
                        && let Some(command) = self.data.catalog.definition(
                            name,
                            world
                                .identity
                                .as_ref()
                                .map_or(oren_shared::Permission::Player, |identity| {
                                    identity.permission
                                }),
                        )
                    {
                        ui.text_wrapped(command.usage());
                    } else {
                        ui.text(&self.data.labels.chat_hint);
                    }
                    if submitted {
                        self.submit(bridge);
                    }
                }
            });
    }

    fn draw_menu(
        &mut self,
        ui: &Ui,
        world: &ClientWorld,
        bridge: &mut EmbeddedBridge,
        gallery_menu: impl FnOnce(&Ui) -> bool,
    ) {
        let flags = WindowFlags::NO_MOVE
            | WindowFlags::NO_RESIZE
            | WindowFlags::NO_COLLAPSE
            | WindowFlags::NO_SAVED_SETTINGS;
        let padding_y = ((self.viewport[1] - 310.0) / 52.0).clamp(3.0, 7.0);
        let _pad = ui.push_style_var(StyleVar::FramePadding([10.0, padding_y]));
        let _corners = ui.push_style_var(StyleVar::FrameRounding(4.0));
        let _margin = ui.push_style_var(StyleVar::WindowPadding([12.0, 10.0]));
        let _title = ui.push_style_color(StyleColor::TitleBg, [0.06, 0.12, 0.18, 1.0]);
        let _title_active = ui.push_style_color(StyleColor::TitleBgActive, [0.06, 0.12, 0.18, 1.0]);
        let _bg = ui.push_style_color(StyleColor::WindowBg, [0.045, 0.075, 0.11, 0.95]);
        let _button = ui.push_style_color(StyleColor::Button, [0.12, 0.18, 0.235, 1.0]);
        let _hover = ui.push_style_color(StyleColor::ButtonHovered, [0.12, 0.38, 0.55, 1.0]);
        let _active = ui.push_style_color(StyleColor::ButtonActive, [0.13, 0.44, 0.64, 1.0]);
        let (position, size) = pause_menu_layout(self.viewport, ui.frame_height_with_spacing());
        ui.window(format!(
            "{}   /   {}###menu",
            oren_shared::GAME_TITLE,
            self.data.labels.menu_title
        ))
        .position(position, Condition::Always)
        .size(size, Condition::Always)
        .flags(flags)
        .build(|| {
            let accent = ui.push_style_color(StyleColor::Button, [0.08, 0.34, 0.49, 1.0]);
            if menu_button(ui, &self.data.labels.resume) {
                self.menu_open = false;
            }
            drop(accent);
            if menu_button(ui, &self.data.labels.settings) {
                self.settings_open = true;
                self.menu_open = false;
            }
            if menu_button(ui, "Управление и справка") {
                self.help_open = true;
            }
            if let Some(snapshot) = world.snapshots.latest()
                && let Some(catalog) = world
                    .skin_catalog
                    .as_ref()
                    .or(snapshot.skin_catalog.as_ref())
                && let Some(identity) = &world.identity
            {
                let current = snapshot
                    .players
                    .iter()
                    .find(|player| player.identity.entity == identity.entity)
                    .map_or(oren_shared::skins::SkinId::default(), |player| player.skin);
                let preview = catalog.find(current).map_or("", |skin| skin.name.as_str());
                let label = ui.calc_text_size(&self.data.labels.skin)[0];
                ui.set_next_item_width((ui.content_region_avail()[0] - label - 10.0).max(64.0));
                if let Some(_popup) = ui.begin_combo(&self.data.labels.skin, preview) {
                    ui.input_text("Поиск скина##player-skin-search", &mut self.skin_query)
                        .build();
                    let query = self.skin_query.trim().to_lowercase();
                    let choices = catalog
                        .skins
                        .iter()
                        .filter(|skin| skin.id.selectable_by(identity.permission))
                        .filter(|skin| {
                            query.is_empty()
                                || skin.name.to_lowercase().contains(&query)
                                || skin.id.get().to_string() == query
                        })
                        .collect::<Vec<_>>();
                    if choices.is_empty() {
                        ui.text_disabled("Скины не найдены");
                    }
                    for row in ListClipper::new(choices.len()).begin(ui).iter() {
                        let skin = choices[row];
                        if ui
                            .selectable_config(format!(
                                "{}: {}##skin-{}",
                                skin.id.get(),
                                skin.name,
                                skin.id.get()
                            ))
                            .selected(skin.id == current)
                            .build()
                            && let Err(error) = bridge.command(&format!("/skin {}", skin.id.get()))
                        {
                            self.failure = Some(error);
                        }
                    }
                }
            }
            if gallery_menu(ui) {
                self.menu_open = false;
            }
            if menu_button(ui, "Титры и лицензии") {
                self.credits_open = true;
            }
            let _exit = ui.push_style_color(StyleColor::Text, [1.0, 0.79, 0.74, 1.0]);
            if menu_button(ui, &self.data.labels.quit)
                && let Err(error) = bridge.command("/quit")
            {
                self.failure = Some(error);
            }
        });
    }

    pub fn look_options(&self) -> (f32, bool) {
        (
            self.overrides
                .look_sensitivity
                .unwrap_or(self.data.look.look_sensitivity),
            self.overrides.invert_y.unwrap_or(self.data.look.invert_y),
        )
    }

    pub(crate) fn active_bindings(&self) -> &BindingsDefinition {
        self.overrides
            .bindings
            .as_ref()
            .unwrap_or(&self.data.bindings)
    }

    pub(crate) fn take_screenshot_press(&mut self) -> bool {
        std::mem::take(&mut self.pending_screenshot)
    }

    pub fn draw_notices(&self, ui: &Ui, messages: &[String]) {
        if messages.is_empty() {
            return;
        }
        ui.window(&self.data.labels.recovery)
            .position(
                [20.0, (self.viewport[1] - 180.0).max(320.0)],
                Condition::Always,
            )
            .size([700.0, 150.0], Condition::Always)
            .flags(
                WindowFlags::NO_INPUTS | WindowFlags::NO_SAVED_SETTINGS | WindowFlags::NO_COLLAPSE,
            )
            .build(|| {
                for message in messages {
                    ui.text_wrapped(message);
                }
            });
    }

    pub fn data_recovery_notice(&self) -> &str {
        &self.data.labels.recovery_data
    }

    pub fn draw_performance(
        &self,
        ui: &Ui,
        visible: bool,
        fps: Option<f64>,
        frame_ms: Option<f64>,
    ) {
        if !visible {
            return;
        }
        let fps = fps.map_or_else(|| "--".to_owned(), |value| format!("{value:.1}"));
        let ms = frame_ms.map_or_else(|| "--".to_owned(), |value| format!("{value:.2}"));
        ui.window(&self.data.labels.fps_title)
            .position(
                [
                    (self.viewport[0] - 330.0).max(20.0),
                    (self.viewport[1] - 120.0).max(20.0),
                ],
                Condition::Always,
            )
            .size([310.0, 100.0], Condition::Always)
            .flags(
                WindowFlags::NO_INPUTS
                    | WindowFlags::NO_SAVED_SETTINGS
                    | WindowFlags::NO_RESIZE
                    | WindowFlags::NO_COLLAPSE,
            )
            .build(|| {
                ui.text(self.data.labels.fps_value.replace("{fps}", &fps));
                ui.text(self.data.labels.frame_time.replace("{ms}", &ms));
            });
    }
    pub fn font_recovery_notice(&self) -> &str {
        &self.data.labels.recovery_font
    }

    pub fn apply_controls(&mut self, controls: &ControlSettings) -> Result<(), String> {
        if controls
            .look_sensitivity
            .is_some_and(|value| !value.is_finite() || !(0.00001..=0.1).contains(&value))
        {
            return Err("Чувствительность вне диапазона".into());
        }
        let previous = self
            .overrides
            .bindings
            .as_ref()
            .unwrap_or(&self.data.bindings);
        let next = controls.bindings.as_ref().unwrap_or(&self.data.bindings);
        next.validate().map_err(|error| error.to_string())?;
        if previous != next {
            self.router
                .replace_bindings(next.clone())
                .map_err(|error| error.to_string())?;
            self.pending_edges = InputEdges::default();
        }
        self.overrides = controls.clone();
        Ok(())
    }

    pub fn apply_chat_settings(&mut self, settings: &ChatSettings) -> Result<(), String> {
        settings.validate()?;
        if self.chat_options != *settings {
            self.chat_options = settings.clone();
            self.chat_last_activity = Instant::now();
        }
        Ok(())
    }

    fn submit(&mut self, bridge: &mut EmbeddedBridge) {
        let text: String = self
            .chat_buffer
            .chars()
            .filter(|character| !character.is_control())
            .take(144)
            .collect();
        if !text.trim().is_empty() {
            let result = if text.starts_with('/') {
                bridge.command(&text).map(|_| ())
            } else {
                bridge.send(&ClientMessage::Chat(oren_shared::ChatMessage {
                    text: text.clone(),
                }))
            };
            if let Err(error) = result {
                self.failure = Some(error);
                return;
            }
        }
        self.input_history.remember(&text);
        self.chat_last_activity = Instant::now();
        self.chat_buffer.clear();
        self.chat_open = false;
    }
}

/// В режиме показа персонажей окно может остаться на заднем плане.
#[derive(Resource)]
pub(crate) struct AssumeFocus;

pub(crate) struct GameInputPlugin {
    initial: InputRuntime,
}

impl GameInputPlugin {
    pub fn from_directory(directory: &Path) -> Result<Self, Box<dyn Error>> {
        let mut previous = None;
        let loaded = InputFiles::read(directory).and_then(|files| {
            let data = files.parse()?;
            previous = Some(files);
            Ok(data)
        });
        let (data, last_error) = match loaded {
            Ok(data) => (data, None),
            Err(error) => {
                warn!("Ввод: {error}; используются встроенные определения");
                (InputData::bundled()?, Some(error.to_string()))
            }
        };
        let mut initial = InputRuntime::new(data)?;
        if cfg!(debug_assertions) {
            initial.watcher = Some(InputWatcher {
                directory: directory.to_owned(),
                previous,
                last_error,
                next_check: Instant::now() + Duration::from_secs(1),
            });
        }
        Ok(Self { initial })
    }
}

impl Plugin for GameInputPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.initial.clone())
            .add_message::<KeyboardInput>()
            .add_message::<KeyboardFocusLost>()
            .add_message::<WindowFocused>()
            .add_message::<MouseButtonInput>()
            .add_message::<MouseMotion>()
            .add_message::<MouseWheel>()
            .add_imgui_input_producers(route_window_input.after(InputSystems));
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct WindowInputEvents<'w, 's> {
    keys: MessageMutator<'w, 's, KeyboardInput>,
    focus: MessageReader<'w, 's, WindowFocused>,
    lost: MessageReader<'w, 's, KeyboardFocusLost>,
    buttons: MessageReader<'w, 's, MouseButtonInput>,
    motion: MessageReader<'w, 's, MouseMotion>,
    wheel: MessageReader<'w, 's, MouseWheel>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GalleryControls<'w> {
    vehicles: Option<ResMut<'w, crate::vehicle_gallery::Gallery>>,
    animations: Option<ResMut<'w, crate::animation_gallery::Gallery>>,
    supplied: Option<ResMut<'w, crate::supplied_skin_photos::gallery::Gallery>>,
}

impl GalleryControls<'_> {
    pub(crate) fn menu(&mut self, ui: &Ui, local_character: Option<Entity>) -> bool {
        if let Some(gallery) = self.vehicles.as_deref_mut()
            && menu_button(ui, "Автомобиль и тюнинг")
        {
            gallery.open();
            return true;
        }
        if let (Some(gallery), Some(owner)) = (self.animations.as_deref_mut(), local_character)
            && menu_button(ui, "Анимации персонажа")
        {
            gallery.open(owner);
            return true;
        }
        if let Some(gallery) = self.supplied.as_deref_mut()
            && menu_button(ui, "Скины и анимации")
        {
            gallery.open();
            return true;
        }
        false
    }

    pub(crate) fn is_open(&self) -> bool {
        self.vehicles
            .as_ref()
            .is_some_and(|gallery| gallery.is_open())
            || self
                .animations
                .as_ref()
                .is_some_and(|gallery| gallery.is_open())
            || self
                .supplied
                .as_ref()
                .is_some_and(|gallery| gallery.is_open())
    }

    pub(crate) fn draw(
        &mut self,
        ui: &Ui,
        world: &ClientWorld,
    ) -> Option<oren_shared::VehicleCustomization> {
        let customization = self
            .vehicles
            .as_deref_mut()
            .and_then(|gallery| gallery.draw(ui, world));
        if let Some(gallery) = self.animations.as_deref_mut() {
            gallery.draw(ui);
        }
        if let Some(gallery) = self.supplied.as_deref_mut() {
            gallery.draw(ui);
        }
        customization
    }

    fn close(&mut self) {
        if let Some(gallery) = self.vehicles.as_deref_mut() {
            gallery.close();
        }
        if let Some(gallery) = self.animations.as_deref_mut() {
            gallery.close();
        }
        if let Some(gallery) = self.supplied.as_deref_mut() {
            gallery.close();
        }
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct ModalPanels<'w> {
    world: Option<ResMut<'w, ClientWorld>>,
    galleries: GalleryControls<'w>,
    city_map: Option<Res<'w, crate::city_map::CityMap>>,
    eye_view: Option<Res<'w, crate::arena_view::first_person::EyeUploads>>,
    live_chase: Option<Res<'w, crate::arena_view::LiveVehicleChase>>,
    live_cabin: Option<Res<'w, crate::arena_view::first_person::cabin::LiveCabin>>,
    appearance: Option<Res<'w, crate::appearance_ui::AppearanceEditor>>,
    free_camera: Option<Res<'w, free_camera::Enabled>>,
}

fn occupied_vehicle(world: Option<&ClientWorld>) -> Option<(NetId, bool)> {
    let world = world?;
    let player = world.identity.as_ref()?.player;
    world.snapshots.latest()?.vehicles.iter().find_map(|car| {
        car.occupants
            .iter()
            .position(|rider| *rider == Some(player))
            .map(|seat| (car.id, seat == 0))
    })
}

fn route_window_input(
    mut state: ResMut<InputRuntime>,
    mut events: WindowInputEvents,
    mut windows: Query<(Entity, &Window, &mut CursorOptions), With<PrimaryWindow>>,
    capture: Option<Res<ImguiInputCapture>>,
    assume: Option<Res<AssumeFocus>>,
    mut panels: ModalPanels,
    startup: Option<Res<crate::renderer_startup::bootstrap::StartupPermission>>,
) {
    state.poll_definitions();
    state.router.begin_frame();
    state.vehicle_mouse_look = ([0.0; 2], false);
    state.free_camera_input = free_camera::FlightInput::default();
    state.pending_free_camera = false;
    state.pending_appearance = false;
    if startup.is_some_and(|permission| !permission.enabled()) {
        for key in events.keys.read() {
            key.text = None;
        }
        events.focus.clear();
        events.lost.clear();
        events.buttons.clear();
        events.motion.clear();
        events.wheel.clear();
        state.router.set_focused(false);
        state.pending_edges = InputEdges::default();
        state.pending_screenshot = false;
        state.vehicle_actions.clear();
        state.focused = false;
        state.window = None;
        return;
    }
    let flight = panels.free_camera.is_some()
        && panels
            .world
            .as_deref()
            .is_some_and(|world| world.free_camera);
    if state.free_camera_active != flight {
        state.router.suppress_held();
        state.free_camera_active = flight;
    }
    let context = if !flight && occupied_vehicle(panels.world.as_deref()).is_some() {
        ControlContext::Vehicle
    } else {
        ControlContext::OnFoot
    };
    state.router.set_context(context);
    let cabin_seat = if panels.eye_view.is_some()
        && panels.live_chase.is_some()
        && panels.live_cabin.is_some()
    {
        panels.world.as_deref().and_then(|world| {
            crate::arena_view::first_person::cabin::selected_seat(
                &world.snapshots.latest()?.vehicles,
                world.identity.as_ref()?.player,
            )
        })
    } else {
        None
    };
    if let VehicleCameraDistance::Cabin(seat) = state.vehicle_camera_distance
        && cabin_seat != Some(seat)
    {
        state.vehicle_camera_distance = VehicleCameraDistance::Near;
    }
    let Ok((window_id, window, mut cursor)) = windows.single_mut() else {
        state.router.set_focused(false);
        state.pending_edges = InputEdges::default();
        state.pending_screenshot = false;
        state.vehicle_actions.clear();
        state.focused = false;
        state.window = None;
        return;
    };
    if state.window != Some(window_id) {
        state.window = Some(window_id);
        state.focused = window.focused;
    }
    state.viewport = [window.width(), window.height()];
    let mut focus_lost = events.lost.read().next().is_some();
    for event in events.focus.read() {
        if event.window == window_id {
            state.focused = event.focused;
            focus_lost |= !event.focused;
        }
    }
    if assume.is_some() {
        state.focused = true;
        focus_lost = false;
    }
    let focused = state.focused && !focus_lost;
    state.router.set_focused(focused);
    let ownership = state.capture(capture.as_deref());
    state.router.set_capture(ownership);
    for event in events.keys.read() {
        if event.window != window_id {
            continue;
        }
        let down = event.state == ButtonState::Pressed;
        let close_modal =
            focused && down && !event.repeat && event.key_code == KeyCode::Escape && state.modal();
        let key_capture = state.capture_for_key(capture.as_deref(), event.key_code);
        state.router.set_capture(key_capture);
        let forward = state
            .router
            .key(event.key_code, down, event.repeat, event.text.as_deref());
        if state.router.take_press(Action::Screenshot) {
            state.pending_screenshot = true;
        }
        if state.router.take_press(Action::FreeCamera) && panels.free_camera.is_some() {
            state.pending_free_camera = true;
        }
        if state.router.take_press(Action::Appearance) && !flight {
            state.pending_appearance = true;
        }
        if state.router.take_press(Action::Fps)
            && let Some(world) = panels.world.as_deref_mut()
        {
            world.toggle_fps();
        }
        if state.router.take_press(Action::HideUi) {
            state.hud_hidden = !state.hud_hidden;
        }
        let open_help = state.router.take_press(Action::Help);
        if !forward || open_help || close_modal || !focused {
            event.text = None;
        }
        if close_modal {
            if state.chat_open {
                state.chat_open = false;
                state.chat_buffer.clear();
            } else if state.settings_open {
                state.settings_open = false;
            } else if state.screenshot_open {
                state.screenshot_open = false;
                if let Some(world) = panels.world.as_deref_mut() {
                    world.screenshot_window = false;
                }
            } else if state.map_open {
                state.map_open = false;
            } else if state.help_open {
                state.help_open = false;
            } else if state.credits_open {
                state.credits_open = false;
            } else if state.gallery_open {
                panels.galleries.close();
                state.gallery_open = false;
            } else {
                state.menu_open = false;
            }
        } else if state.map_open && state.router.just_pressed(Action::Map) {
            state.map_open = false;
        } else if !state.modal() {
            if state.router.just_pressed(Action::OpenChat) {
                state.chat_open = true;
                state.focus_chat = true;
                state.chat_last_activity = Instant::now();
                state.input_history.reset_navigation();
            } else if state.router.just_pressed(Action::Menu) {
                state.credits_open = false;
                state.menu_open = true;
            } else if panels.city_map.is_some() && state.router.just_pressed(Action::Map) {
                state.map_open = true;
            } else if open_help {
                state.help_open = true;
            }
        }
        let ownership = state.capture(capture.as_deref());
        state.router.set_capture(ownership);
    }
    for event in events.buttons.read() {
        if event.window == window_id {
            state.router.button(
                PhysicalButton::Mouse(event.button),
                event.state == ButtonState::Pressed,
                false,
            );
        }
    }
    for event in events.motion.read() {
        state.router.pointer_motion(event.delta.to_array());
    }
    for event in events.wheel.read() {
        if event.window == window_id {
            state.router.scroll(match event.unit {
                MouseScrollUnit::Line => event.y,
                MouseScrollUnit::Pixel => event.y / 40.0,
            });
        }
    }
    state.pending_edges.jump |= state.router.just_pressed(Action::Jump);
    state.pending_edges.fire |= state.router.just_pressed(Action::Fire);
    state.pending_edges.reload |= state.router.just_pressed(Action::Reload);
    state.pending_edges.interact |= state.router.just_pressed(Action::Interact);
    let ownership = state.capture(capture.as_deref());
    state.clear_captured_edges(ownership);
    if focused && !ownership.keyboard && !flight {
        if context == ControlContext::Vehicle && state.router.just_pressed(Action::CameraCycle) {
            state.vehicle_camera_distance = state.vehicle_camera_distance.next(cabin_seat);
        }
        for (key, action) in [
            (Action::EnterDriver, VehicleAction::DriverSeat),
            (Action::EnterPassenger, VehicleAction::PassengerSeat),
            (Action::Key, VehicleAction::Key),
            (Action::Engine, VehicleAction::Engine),
            (Action::Door, VehicleAction::SeatDoor),
            (
                Action::Hood,
                VehicleAction::Panel(oren_shared::VehiclePanel::Hood),
            ),
            (
                Action::Trunk,
                VehicleAction::Panel(oren_shared::VehiclePanel::Trunk),
            ),
            (Action::Lock, VehicleAction::Lock),
            (Action::Interact, VehicleAction::NearbyPanel),
            (Action::Lights, VehicleAction::Lights),
            (Action::IndicatorLeft, VehicleAction::IndicatorLeft),
            (Action::IndicatorRight, VehicleAction::IndicatorRight),
            (Action::Hazard, VehicleAction::Hazard),
            (Action::Horn, VehicleAction::Horn),
            (Action::Wipers, VehicleAction::Wipers),
            (Action::Washer, VehicleAction::Washer),
            (Action::Window, VehicleAction::Window),
            (Action::InteriorLight, VehicleAction::InteriorLight),
        ] {
            if state.router.just_pressed(key) && state.vehicle_actions.len() < 16 {
                state.vehicle_actions.push_back(action);
            }
        }
    } else {
        state.vehicle_actions.clear();
    }
    if !focused {
        state.pending_edges = InputEdges::default();
        state.pending_screenshot = false;
    }
    let scroll = state.router.wheel();
    if context == ControlContext::OnFoot && !flight {
        if panels.eye_view.is_some() {
            let inspection = panels
                .appearance
                .as_deref()
                .is_some_and(crate::appearance_ui::AppearanceEditor::showing);
            if focused && !state.modal() && !inspection {
                let cycle = !ownership.keyboard && state.router.just_pressed(Action::CameraCycle);
                let scroll = if ownership.mouse { 0.0 } else { scroll };
                state.on_foot_view_change(cycle, scroll);
            }
        } else if scroll != 0.0 {
            state.orbit_distance = (state.orbit_distance * 1.2_f32.powf(-scroll))
                .clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        }
    }
    let [dx, dy] = state.router.pointer_delta();
    let (sensitivity, inverted) = state.look_options();
    let direction = if inverted { 1.0 } else { -1.0 };
    let mouse_radians = [-dx * sensitivity, direction * dy * sensitivity];
    let pointer_owned = focused && !state.capture(capture.as_deref()).mouse;
    if flight {
        let intent = state.router.player_intent(0.0, 0.0);
        state.free_camera_input = free_camera::FlightInput {
            movement: Vec3::new(
                intent.movement[0],
                f32::from(u8::from(intent.jump)) - f32::from(u8::from(intent.crouch)),
                intent.movement[1],
            ),
            mouse_radians,
            wheel_lines: scroll,
            boost: intent.sprint,
        };
    } else {
        state.vehicle_mouse_look = (mouse_radians, pointer_owned);
        state.view_yaw = (state.view_yaw + mouse_radians[0]).rem_euclid(std::f32::consts::TAU);
        state.view_pitch = (state.view_pitch + mouse_radians[1])
            .clamp(-state.data.look.pitch_limit, state.data.look.pitch_limit);
    }
    cursor.visible = !pointer_owned;
    cursor.grab_mode = if !pointer_owned {
        CursorGrabMode::None
    } else if cfg!(target_os = "windows") {
        CursorGrabMode::Confined
    } else {
        CursorGrabMode::Locked
    };
}

pub(crate) fn send_intentions(
    mut state: ResMut<InputRuntime>,
    capture: Option<Res<ImguiInputCapture>>,
    bridge: Option<NonSendMut<EmbeddedBridge>>,
    world: Option<Res<ClientWorld>>,
    free_camera: Option<Res<free_camera::Enabled>>,
) {
    let ownership = state.capture(capture.as_deref());
    state.router.set_capture(ownership);
    state.clear_captured_edges(ownership);
    if !state.focused || ownership.keyboard {
        state.vehicle_actions.clear();
    }
    let Some(mut bridge) = bridge else { return };
    if std::mem::take(&mut state.pending_free_camera)
        && state.focused
        && !ownership.keyboard
        && let Err(error) = bridge.command("/fly")
    {
        state.failure = Some(error);
    }
    if free_camera.is_some() && world.as_deref().is_some_and(|world| world.free_camera) {
        state.vehicle_actions.clear();
        state.pending_edges = InputEdges::default();
        match occupied_vehicle(world.as_deref()) {
            Some((vehicle, true)) => {
                state.last_sent = None;
                send_pedal_sample(&mut state, &mut bridge, vehicle, VehicleInput::default());
            }
            Some((_, false)) => state.last_sent = None,
            None => {
                state.last_vehicle_input = None;
                let intent = PlayerInput {
                    view_yaw: state.view_yaw,
                    view_pitch: state.view_pitch,
                    ..PlayerInput::default()
                };
                if let Err(error) =
                    send_player_sample(&mut state, &mut bridge, intent, Instant::now())
                {
                    state.failure = Some(error);
                }
            }
        }
        return;
    }
    if state.free_camera_active {
        // Сервер уже отключил полёт, а ввод в этом кадре ещё относится к камере.
        state.pending_edges = InputEdges::default();
        return;
    }
    if let Some(action) = state.vehicle_actions.front().copied() {
        match send_vehicle_message(&mut state, &mut bridge, |sequence| {
            ClientMessage::VehicleAction { sequence, action }
        }) {
            Ok(()) => {
                state.vehicle_actions.pop_front();
            }
            Err(error) => {
                state.failure = Some(error);
                return;
            }
        }
    }
    if let Some((vehicle, driver)) = occupied_vehicle(world.as_deref()) {
        // Нажатия, сделанные до посадки, в машине не нужны.
        state.pending_edges = InputEdges::default();
        state.last_sent = None;
        if driver {
            send_pedals(&mut state, &mut bridge, vehicle);
        }
        return;
    }
    state.last_vehicle_input = None;
    let mut input = state.router.player_intent(state.view_yaw, state.view_pitch);
    state.pending_edges.apply_to(&mut input);
    let previous = state.last_sent.unwrap_or_default();
    let transmitted_edges = InputEdges {
        jump: prepare_edge(state.pending_edges.jump, previous.jump, &mut input.jump),
        fire: prepare_edge(state.pending_edges.fire, previous.fire, &mut input.fire),
        reload: prepare_edge(
            state.pending_edges.reload,
            previous.reload,
            &mut input.reload,
        ),
        interact: prepare_edge(
            state.pending_edges.interact,
            previous.interact,
            &mut input.interact,
        ),
    };
    match send_player_sample(&mut state, &mut bridge, input, Instant::now()) {
        Ok(Some(_)) => {
            state.pending_edges.jump &= !transmitted_edges.jump;
            state.pending_edges.fire &= !transmitted_edges.fire;
            state.pending_edges.reload &= !transmitted_edges.reload;
            state.pending_edges.interact &= !transmitted_edges.interact;
        }
        Ok(None) => {}
        Err(error) => {
            state.failure = Some(error.clone());
            error!("Ввод: {error}");
        }
    }
}

fn send_player_sample(
    state: &mut InputRuntime,
    bridge: &mut EmbeddedBridge,
    input: PlayerInput,
    now: Instant,
) -> Result<Option<u64>, String> {
    let changed = state.last_sent.as_ref() != Some(&input);
    let urgent_release = controls_are_neutral(&input)
        && state
            .last_sent
            .as_ref()
            .is_some_and(|previous| !controls_are_neutral(previous));
    if !changed || (now < state.next_send && !urgent_release) {
        return Ok(None);
    }
    let sequence = state
        .last_sequence
        .map_or(Some(1), |sequence| sequence.checked_add(1))
        .ok_or("Исчерпаны номера ввода")?;
    bridge.send(&ClientMessage::PlayerInput { sequence, input })?;
    state.last_sequence = Some(sequence);
    state.last_sent = Some(input);
    state.next_send = now + Duration::from_secs_f64(1.0 / f64::from(oren_shared::SIMULATION_HZ));
    Ok(Some(sequence))
}

pub(crate) fn send_vehicle_message(
    state: &mut InputRuntime,
    bridge: &mut EmbeddedBridge,
    message: impl FnOnce(u64) -> ClientMessage,
) -> Result<(), String> {
    let sequence = state
        .last_sequence
        .unwrap_or_default()
        .checked_add(1)
        .ok_or("Исчерпаны номера ввода")?;
    bridge.send(&message(sequence))?;
    state.last_sequence = Some(sequence);
    Ok(())
}

fn send_pedals(state: &mut InputRuntime, bridge: &mut EmbeddedBridge, vehicle: NetId) {
    let held = |key| f32::from(u8::from(state.router.held(key)));
    let input = VehicleInput {
        throttle: held(Action::Throttle),
        brake: held(Action::Brake),
        steering: held(Action::SteerRight) - held(Action::SteerLeft),
        handbrake: state.router.held(Action::Handbrake),
    };
    send_pedal_sample(state, bridge, vehicle, input);
}

fn send_pedal_sample(
    state: &mut InputRuntime,
    bridge: &mut EmbeddedBridge,
    vehicle: NetId,
    input: VehicleInput,
) {
    let now = Instant::now();
    let urgent = input == VehicleInput::default()
        && state.last_vehicle_input.is_some_and(|last| last != input);
    if now < state.next_send && !urgent {
        return;
    }
    match send_vehicle_message(state, bridge, |sequence| ClientMessage::VehicleInput {
        sequence,
        vehicle,
        input,
    }) {
        Ok(()) => {
            state.last_vehicle_input = Some(input);
            state.next_send =
                now + Duration::from_secs_f64(1.0 / f64::from(oren_shared::SIMULATION_HZ));
        }
        Err(error) => state.failure = Some(error),
    }
}

pub(crate) fn controls_are_neutral(input: &PlayerInput) -> bool {
    input.movement == [0.0; 2]
        && !input.fire
        && !input.aim
        && !input.jump
        && !input.crouch
        && !input.sprint
        && !input.walk
        && !input.reload
        && !input.interact
}

fn prepare_edge(pending: bool, previous: bool, sampled: &mut bool) -> bool {
    if pending && previous {
        // Между двумя нажатиями сервер должен увидеть отпускание кнопки.
        *sampled = false;
        false
    } else {
        pending
    }
}
