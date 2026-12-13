//! Versioned settings, validated before they can affect input, window or camera state.

mod graphics;

pub use graphics::{
    Antialiasing, GraphicsPreset, GraphicsProfile, bundled as bundled_graphics,
    load_all as load_graphics,
};

use crate::input::BindingsDefinition;
use serde::{Deserialize, Serialize};

/// Current settings schema. Version one used a flat layout and migrates on load.
pub const SETTINGS_VERSION: u16 = 3;

/// Portable window mode; monitor-specific IDs are never persisted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayMode {
    /// Resizable decorated window.
    Windowed,
    /// Borderless fullscreen on the current monitor.
    Borderless,
    /// Exclusive fullscreen using the configured resolution when available.
    Fullscreen,
}

/// Immediately applied display options implemented by the renderer/window backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplaySettings {
    /// Physical window width; 640 through 7680 pixels.
    pub width: u32,
    /// Physical window height; 360 through 4320 pixels.
    pub height: u32,
    /// Window mode without a hardcoded monitor index.
    pub mode: DisplayMode,
    /// Automatic synchronized or unsynchronized presentation.
    pub vsync: bool,
    /// Maximum client updates per second; zero is unlimited, otherwise 30 through 360.
    pub fps_limit: u16,
}

/// Optional player overrides layered over editable data/input.ron and bindings.ron.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlSettings {
    /// Radians per physical mouse pixel; None uses the data definition.
    pub look_sensitivity: Option<f32>,
    /// Vertical inversion; None uses the data definition.
    pub invert_y: Option<bool>,
    /// Complete validated mapping; None uses the data definition.
    pub bindings: Option<BindingsDefinition>,
}

/// Camera options that currently affect a real perspective projection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSettings {
    /// Vertical third-person field of view in degrees, 60 through 110.
    pub fov_degrees: f32,
    /// Vertical first-person field of view in degrees, 60 through 110.
    #[serde(default = "default_first_person_fov")]
    pub first_person_fov_degrees: f32,
}

fn default_first_person_fov() -> f32 {
    85.0
}

/// Independent client chat appearance; values are loaded from editable data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatSettings {
    /// Base font height in pixels, from 12 through 32.
    pub font_size: f32,
    /// Independent chat scale, from 0.75 through 2.
    pub scale: f32,
    /// Requested number of visible rows, from 5 through 25.
    pub visible_lines: u8,
    /// Chat background opacity, from zero through one.
    pub opacity: f32,
    /// Display each message's authoritative game-time prefix.
    pub timestamps: bool,
    /// Fade idle chat using local monotonic time.
    pub fade_enabled: bool,
    /// Fully visible idle interval in real seconds, from zero through 300.
    pub fade_delay_seconds: f32,
    /// Smooth fade duration in real seconds, from 0.1 through 60.
    pub fade_duration_seconds: f32,
}

impl ChatSettings {
    /// Read chat defaults from the same single data/settings.ron definition.
    pub fn bundled() -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Defaults {
            chat: ChatSettings,
        }
        let defaults: Defaults = ron::de::from_bytes(include_bytes!("../../../data/settings.ron"))
            .map_err(|error| error.to_string())?;
        defaults.chat.validate()?;
        Ok(defaults.chat)
    }
    /// Reject invalid values before persistence or any live UI change.
    pub fn validate(&self) -> Result<(), String> {
        if !self.font_size.is_finite()
            || !(12.0..=32.0).contains(&self.font_size)
            || !self.scale.is_finite()
            || !(0.75..=2.0).contains(&self.scale)
            || !(5..=25).contains(&self.visible_lines)
            || !self.opacity.is_finite()
            || !(0.0..=1.0).contains(&self.opacity)
            || !self.fade_delay_seconds.is_finite()
            || !(0.0..=300.0).contains(&self.fade_delay_seconds)
            || !self.fade_duration_seconds.is_finite()
            || !(0.1..=60.0).contains(&self.fade_duration_seconds)
        {
            return Err("Настройки чата: значение вне диапазона".into());
        }
        Ok(())
    }
}

/// Independent master volume and mixer buses. All gains are linear, from zero to one.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioSettings {
    /// Overall game volume.
    pub master: f32,
    /// Character and short effects.
    pub effects: f32,
    /// Engines, tires, and vehicle controls.
    pub vehicles: f32,
    /// Weather and the surrounding world.
    pub ambience: f32,
    /// Interface and chat feedback.
    pub interface: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master: 1.0,
            effects: 1.0,
            vehicles: 1.0,
            ambience: 1.0,
            interface: 1.0,
        }
    }
}

impl AudioSettings {
    fn validate(self) -> Result<(), String> {
        if [
            self.master,
            self.effects,
            self.vehicles,
            self.ambience,
            self.interface,
        ]
        .into_iter()
        .all(|gain| (0.0..=1.0).contains(&gain))
        {
            Ok(())
        } else {
            Err("Настройки звука: громкость вне диапазона".into())
        }
    }
}

/// Current settings document shared by the live editors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Schema version; callers cannot apply unsupported versions.
    pub version: u16,
    /// Display/presentation settings.
    pub display: DisplaySettings,
    /// Player input overrides.
    pub controls: ControlSettings,
    /// Camera projection settings.
    pub camera: CameraSettings,
    /// Independent chat appearance and optional timestamp/fade controls.
    pub chat: ChatSettings,
    /// Device-independent gain controls. Older v3 documents omit this field.
    #[serde(default)]
    pub audio: AudioSettings,
    /// Graphics options. Documents written before the graphics menu get the
    /// Medium preset, which is the camera the game always had.
    #[serde(default = "default_graphics")]
    pub graphics: GraphicsProfile,
    /// Show contextual action keys. Pre-existing profiles keep the visible default.
    #[serde(default = "default_action_hints")]
    pub action_hints: bool,
}

fn default_action_hints() -> bool {
    true
}

/// The bundled Medium preset.
pub fn default_graphics() -> GraphicsProfile {
    bundled_graphics().map_or(
        GraphicsProfile {
            draw_distance_m: 4096.0,
            shadows: true,
            shadow_cascades: 4,
            shadow_distance_m: 120.0,
            shadow_map_size: 2048,
            antialiasing: Antialiasing::Fxaa,
            ssao: true,
            bloom: true,
            fog: true,
            motion_blur: false,
            headlight_cars: 4,
        },
        |all| all[GraphicsPreset::Medium as usize],
    )
}

#[derive(Deserialize)]
struct Header {
    version: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySettings {
    version: u16,
    width: u32,
    height: u32,
    vsync: bool,
    fps_limit: u16,
    look_sensitivity: f32,
    invert_y: bool,
    fov_degrees: f32,
    bindings: Option<BindingsDefinition>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionTwo {
    version: u16,
    display: DisplaySettings,
    controls: ControlSettings,
    camera: CameraSettings,
}

impl Settings {
    /// Load the compiled defaults from the same editable data shipped with the game.
    pub fn bundled() -> Result<Self, String> {
        Self::decode(include_bytes!("../../../data/settings.ron"))
    }

    /// Parse version three or migrate the explicitly defined version one/two schemas.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 1024 * 1024 {
            return Err("Настройки больше 1 МиБ".into());
        }
        let header: Header = ron::de::from_bytes(bytes).map_err(|error| error.to_string())?;
        let settings = match header.version {
            SETTINGS_VERSION => ron::de::from_bytes(bytes).map_err(|error| error.to_string())?,
            2 => {
                let old: VersionTwo =
                    ron::de::from_bytes(bytes).map_err(|error| error.to_string())?;
                if old.version != 2 {
                    return Err("Некорректная версия старых настроек".into());
                }
                Self {
                    version: SETTINGS_VERSION,
                    display: old.display,
                    controls: old.controls,
                    camera: old.camera,
                    chat: ChatSettings::bundled()?,
                    audio: AudioSettings::default(),
                    graphics: default_graphics(),
                    action_hints: default_action_hints(),
                }
            }
            1 => {
                let old: LegacySettings =
                    ron::de::from_bytes(bytes).map_err(|error| error.to_string())?;
                if old.version != 1 {
                    return Err("Некорректная версия старых настроек".into());
                }
                Self {
                    version: SETTINGS_VERSION,
                    display: DisplaySettings {
                        width: old.width,
                        height: old.height,
                        mode: DisplayMode::Windowed,
                        vsync: old.vsync,
                        fps_limit: old.fps_limit,
                    },
                    controls: ControlSettings {
                        look_sensitivity: Some(old.look_sensitivity),
                        invert_y: Some(old.invert_y),
                        bindings: old.bindings,
                    },
                    camera: CameraSettings {
                        fov_degrees: old.fov_degrees,
                        first_person_fov_degrees: default_first_person_fov(),
                    },
                    chat: ChatSettings::bundled()?,
                    audio: AudioSettings::default(),
                    graphics: default_graphics(),
                    action_hints: default_action_hints(),
                }
            }
            version => return Err(format!("Неподдерживаемая версия настроек: {version}")),
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Validate the whole candidate before making any live changes.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != SETTINGS_VERSION
            || !(640..=7680).contains(&self.display.width)
            || !(360..=4320).contains(&self.display.height)
            || (self.display.fps_limit != 0 && !(30..=360).contains(&self.display.fps_limit))
            || [
                self.camera.fov_degrees,
                self.camera.first_person_fov_degrees,
            ]
            .iter()
            .any(|value| !value.is_finite() || !(60.0..=110.0).contains(value))
            || self
                .controls
                .look_sensitivity
                .is_some_and(|value| !value.is_finite() || !(0.00001..=0.1).contains(&value))
        {
            return Err("Настройки: неподдерживаемая версия или значение вне диапазона".into());
        }
        if let Some(bindings) = &self.controls.bindings {
            bindings.validate().map_err(|error| error.to_string())?;
        }
        self.chat.validate()?;
        self.audio.validate()?;
        self.graphics.validate()?;
        Ok(())
    }

    /// Serialize only a validated current document, ready for DocumentStore::save.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map(String::into_bytes)
            .map_err(|error| error.to_string())
    }
}
