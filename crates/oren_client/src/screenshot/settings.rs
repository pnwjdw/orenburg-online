//! Screenshot preferences and native PNG/JPEG encoding. Capture scheduling and
//! file publication belong to the parent; this module never captures the desktop.

mod paths;

use image::{DynamicImage, ExtendedColorType, ImageEncoder, imageops::FilterType};
use oren_persist::{CopyKind, FileStorage, Storage, StorageKey, ValidatedBytes};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

const FILE: &str = "screenshot.ron";
const SETTINGS_LIMIT: usize = 64 * 1024;
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_ENCODED_BYTES: usize = 256 * 1024 * 1024;

/// Formats supported by the linked Rust codecs; no external process is needed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Format {
    #[default]
    Png,
    Jpeg,
}

impl Format {
    pub(crate) const ALL: [Self; 2] = [Self::Png, Self::Jpeg];

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }
}

/// Maximum output rectangle. Smaller source frames are never enlarged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Size {
    #[default]
    Original,
    P2160,
    P1440,
    P1080,
    P720,
}

impl Size {
    pub(crate) const ALL: [Self; 5] = [
        Self::Original,
        Self::P2160,
        Self::P1440,
        Self::P1080,
        Self::P720,
    ];

    pub(crate) fn dimensions(self, width: u32, height: u32) -> (u32, u32) {
        let (limit_w, limit_h) = match self {
            Self::Original => return (width, height),
            Self::P2160 => (3840, 2160),
            Self::P1440 => (2560, 1440),
            Self::P1080 => (1920, 1080),
            Self::P720 => (1280, 720),
        };
        if width == 0 || height == 0 || (width <= limit_w && height <= limit_h) {
            return (width, height);
        }
        if u64::from(width) * u64::from(limit_h) > u64::from(height) * u64::from(limit_w) {
            (
                limit_w,
                ((u64::from(height) * u64::from(limit_w) / u64::from(width)) as u32).max(1),
            )
        } else {
            (
                ((u64::from(width) * u64::from(limit_h) / u64::from(height)) as u32).max(1),
                limit_h,
            )
        }
    }
}

/// A versioned document independent of the user's physical key bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub version: u16,
    pub format: Format,
    pub size: Size,
    pub jpeg_quality: u8,
    /// Empty selects `userdata/screenshots` below the discovered game root.
    /// Relative folders are also relative to that root, never the process CWD.
    pub folder: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            format: Format::Png,
            size: Size::Original,
            jpeg_quality: 95,
            folder: String::new(),
        }
    }
}

impl Settings {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.version != 1 || !(1..=100).contains(&self.jpeg_quality) {
            return Err("Некорректная версия настроек снимков или качество JPEG (1–100)".into());
        }
        paths::validate_choice(&self.folder)
    }

    /// Check the discovered game root and every existing target ancestor before
    /// any caller creates a directory/file or opens it in the system launcher.
    /// This is deliberately read-only; repeat it immediately before writing.
    pub(crate) fn folder(&self, game_root: &Path) -> Result<PathBuf, String> {
        self.validate()?;
        paths::resolve(game_root, &self.folder)
    }
}

fn decode(bytes: &[u8]) -> Result<Settings, String> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    let settings: Settings = ron::from_str(text).map_err(|error| error.to_string())?;
    settings.validate()?;
    Ok(settings)
}

/// Load a valid primary/backup, otherwise defaults. A read does not create the
/// settings directory, and an outside-Z or redirected directory is never opened.
pub(crate) fn load(directory: &Path) -> Settings {
    let Ok(directory) = paths::checked_directory(directory) else {
        return Settings::default();
    };
    if !directory.is_dir() {
        return Settings::default();
    }
    let (Ok(storage), Ok(key)) = (FileStorage::open(&directory), StorageKey::new(FILE)) else {
        return Settings::default();
    };
    [CopyKind::Primary, CopyKind::Backup]
        .into_iter()
        .find_map(|copy| {
            storage
                .read(&key, copy, SETTINGS_LIMIT)
                .ok()
                .flatten()
                .and_then(|bytes| decode(&bytes).ok())
        })
        .unwrap_or_default()
}

/// Atomic persistence with a previously validated backup, confined to Z.
pub(crate) fn save(directory: &Path, settings: &Settings) -> Result<(), String> {
    settings.validate()?;
    let directory = paths::checked_directory(directory)?;
    let mut storage = FileStorage::open(&directory).map_err(|error| error.to_string())?;
    let key = StorageKey::new(FILE).map_err(|error| error.to_string())?;
    let text = ron::ser::to_string_pretty(settings, ron::ser::PrettyConfig::default())
        .map_err(|error| error.to_string())?;
    let current = ValidatedBytes::new(text.into_bytes(), |bytes| decode(bytes).map(|_| ()))
        .map_err(|error| error.to_string())?;
    let previous = storage
        .read(&key, CopyKind::Primary, SETTINGS_LIMIT)
        .map_err(|error| error.to_string())?
        .and_then(|bytes| ValidatedBytes::new(bytes, |bytes| decode(bytes).map(|_| ())).ok());
    storage
        .commit(&key, &current, previous.as_ref())
        .map_err(|error| error.to_string())
}

pub(crate) struct Encoded {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Encode exactly the selected native format. PNG preserves RGBA8 pixels at
/// original size; JPEG uses its own quality and RGB8. Both obey the size limit.
pub(crate) fn encode(image: DynamicImage, settings: &Settings) -> Result<Encoded, String> {
    settings.validate()?;
    let (width, height) = (image.width(), image.height());
    if width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(
            "Недопустимый размер снимка (не более 16384 по стороне и 64 млн пикселей)".into(),
        );
    }
    let (output_w, output_h) = settings.size.dimensions(width, height);
    let image = if (output_w, output_h) == (width, height) {
        image
    } else {
        image.resize_exact(output_w, output_h, FilterType::Lanczos3)
    };
    let mut bytes = LimitedOutput(Vec::new());
    match settings.format {
        Format::Png => {
            let rgba = image.into_rgba8();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&rgba, output_w, output_h, ExtendedColorType::Rgba8)
                .map_err(|error| error.to_string())?;
        }
        Format::Jpeg => {
            let rgb = image.into_rgb8();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, settings.jpeg_quality)
                .encode(&rgb, output_w, output_h, ExtendedColorType::Rgb8)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(Encoded {
        bytes: bytes.0,
        width: output_w,
        height: output_h,
    })
}

struct LimitedOutput(Vec<u8>);
impl io::Write for LimitedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_ENCODED_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("Снимок превышает 256 МиБ"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
