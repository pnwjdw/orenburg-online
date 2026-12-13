//! Video recording settings, saved in `userdata/video.ron`.

use oren_persist::{CopyKind, FileStorage, Storage, StorageKey, ValidatedBytes};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILE: &str = "video.ron";
const LIMIT: usize = 64 * 1024;

/// Video codec inside the MP4 container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Codec {
    /// H.264/AVC: plays everywhere.
    #[default]
    H264,
    /// H.265/HEVC: smaller files; needs a hardware or system encoder.
    Hevc,
}

/// Frame size of the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Resolution {
    /// Exactly the game window.
    #[default]
    Window,
    P480,
    P720,
    P1080,
    P1440,
}

impl Resolution {
    pub const ALL: [Self; 5] = [
        Self::Window,
        Self::P480,
        Self::P720,
        Self::P1080,
        Self::P1440,
    ];

    /// Fixed output height; `None` follows the window.
    pub fn height(self) -> Option<u32> {
        match self {
            Self::Window => None,
            Self::P480 => Some(480),
            Self::P720 => Some(720),
            Self::P1080 => Some(1080),
            Self::P1440 => Some(1440),
        }
    }
}

/// Picture quality (bits per pixel of the encoder bitrate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quality {
    Low,
    Medium,
    #[default]
    High,
    Maximum,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Maximum];

    pub fn bits_per_pixel(self) -> f64 {
        match self {
            Self::Low => 0.05,
            Self::Medium => 0.08,
            Self::High => 0.12,
            Self::Maximum => 0.2,
        }
    }
}

/// Frame rates offered in the settings.
pub const FRAME_RATES: [u32; 3] = [24, 30, 60];
/// AAC bitrates offered in the settings (kbit/s).
pub const AUDIO_BITRATES: [u32; 3] = [128, 160, 192];

/// Everything the player can configure about recordings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoSettings {
    pub version: u16,
    /// Folder for recordings; empty means `videos` in the game folder.
    pub folder: String,
    pub codec: Codec,
    pub resolution: Resolution,
    pub fps: u32,
    pub quality: Quality,
    /// AAC bitrate in kbit/s.
    pub audio_bitrate: u32,
    pub record_game: bool,
    pub game_volume: f32,
    pub record_system: bool,
    pub system_volume: f32,
    pub record_microphone: bool,
    /// Microphone name; empty means the Windows default microphone.
    pub microphone: String,
    pub microphone_volume: f32,
    /// Show the REC badge in the game (it never appears in the video).
    pub indicator: bool,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            version: 1,
            folder: String::new(),
            codec: Codec::H264,
            resolution: Resolution::Window,
            fps: 30,
            quality: Quality::High,
            audio_bitrate: 192,
            record_game: true,
            game_volume: 1.0,
            record_system: true,
            system_volume: 1.0,
            record_microphone: false,
            microphone: String::new(),
            microphone_volume: 1.0,
            indicator: true,
        }
    }
}

impl VideoSettings {
    pub fn validate(&self) -> Result<(), String> {
        let volume = |value: f32| value.is_finite() && (0.0..=2.0).contains(&value);
        if self.version != 1 {
            return Err("неизвестная версия настроек видео".into());
        }
        if !FRAME_RATES.contains(&self.fps) || !AUDIO_BITRATES.contains(&self.audio_bitrate) {
            return Err("недопустимая частота кадров или битрейт звука".into());
        }
        if ![self.game_volume, self.system_volume, self.microphone_volume]
            .into_iter()
            .all(volume)
        {
            return Err("громкость должна быть от 0 до 2".into());
        }
        if self.folder.chars().count() > 260 || self.microphone.chars().count() > 256 {
            return Err("слишком длинный путь или имя микрофона".into());
        }
        if self
            .folder
            .chars()
            .chain(self.microphone.chars())
            .any(char::is_control)
        {
            return Err("управляющие символы в настройках видео".into());
        }
        Ok(())
    }

    /// Whether the recording carries an audio track at all.
    pub fn has_audio(&self) -> bool {
        self.record_game || self.record_system || self.record_microphone
    }
}

fn decode(bytes: &[u8]) -> Result<VideoSettings, String> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    let settings: VideoSettings = ron::from_str(text).map_err(|error| error.to_string())?;
    settings.validate()?;
    Ok(settings)
}

/// Saved settings, their validated backup, or the defaults.
pub fn load(directory: &Path) -> VideoSettings {
    let (Ok(storage), Ok(key)) = (FileStorage::open(directory), StorageKey::new(FILE)) else {
        return VideoSettings::default();
    };
    [CopyKind::Primary, CopyKind::Backup]
        .into_iter()
        .find_map(|copy| {
            storage
                .read(&key, copy, LIMIT)
                .ok()
                .flatten()
                .and_then(|bytes| decode(&bytes).ok())
        })
        .unwrap_or_default()
}

/// Atomically save settings, keeping the previous generation as backup.
pub fn save(directory: &Path, settings: &VideoSettings) -> Result<(), Box<dyn std::error::Error>> {
    let mut storage = FileStorage::open(directory)?;
    let key = StorageKey::new(FILE)?;
    let text = ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())?;
    let current = ValidatedBytes::new(text.into_bytes(), |bytes| decode(bytes).map(|_| ()))?;
    let previous = storage
        .read(&key, CopyKind::Primary, LIMIT)?
        .and_then(|bytes| ValidatedBytes::new(bytes, |bytes| decode(bytes).map(|_| ())).ok());
    storage.commit(&key, &current, previous.as_ref())?;
    Ok(())
}
