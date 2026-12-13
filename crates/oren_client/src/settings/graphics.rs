//! Editable graphics profiles shared by client settings and benchmark (§M8:
//! presets «Низкие», «Средние», «Высокие», «Ультра» and every option on its
//! own). The values live in `data/graphics-presets.ron`.

use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read, path::Path};

/// Named client graphics presets.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum GraphicsPreset {
    /// Short view distance, few shadows, no post-processing: weak GPUs.
    Low,
    /// The normal look: SSAO, bloom, FXAA, four shadow cascades.
    Medium,
    /// Sharper and longer shadows, more lit cars.
    High,
    /// Temporal antialiasing, the longest shadows and every lamp.
    Ultra,
}

impl GraphicsPreset {
    /// Every preset, weakest first.
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    /// Russian menu name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Низкие",
            Self::Medium => "Средние",
            Self::High => "Высокие",
            Self::Ultra => "Ультра",
        }
    }

    /// First-launch choice from the adapter the renderer picked: software
    /// rendering gets Low, integrated graphics Medium, a current discrete GPU
    /// High, and the newest generations Ultra.
    pub fn for_adapter(name: &str, integrated: bool, software: bool) -> Self {
        let name = name.to_ascii_lowercase();
        if software {
            Self::Low
        } else if integrated
            || name.contains("intel")
            || name.contains("radeon(tm) graphics")
            || name.contains("vega")
        {
            Self::Medium
        } else if ["rtx 40", "rtx 50", "rx 7", "rx 9"]
            .iter()
            .any(|family| name.contains(family))
        {
            Self::Ultra
        } else {
            Self::High
        }
    }

    /// Load one profile from the runtime's editable graphics definitions.
    pub fn load(self, path: &Path) -> Result<GraphicsProfile, String> {
        Ok(load_all(path)?[self as usize])
    }
}

/// Edge smoothing. SSAO and the temporal modes need multisampling off, so
/// MSAA turns SSAO off (see `GraphicsProfile::effective_ssao`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Antialiasing {
    /// No smoothing.
    Off,
    /// Fast approximate antialiasing after the frame.
    Fxaa,
    /// Temporal antialiasing (jittered frames blended over time).
    Taa,
    /// Four-sample multisampling of geometry edges.
    Msaa4,
}

impl Antialiasing {
    /// Every mode in menu order.
    pub const ALL: [Self; 4] = [Self::Off, Self::Fxaa, Self::Taa, Self::Msaa4];

    /// Russian menu name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Выключено",
            Self::Fxaa => "FXAA",
            Self::Taa => "TAA",
            Self::Msaa4 => "MSAA ×4",
        }
    }
}

/// One full set of graphics options.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphicsProfile {
    /// Camera far plane in world metres.
    pub draw_distance_m: f32,
    /// Sun shadows at all.
    pub shadows: bool,
    /// Number of directional sunlight shadow cascades.
    pub shadow_cascades: usize,
    /// Maximum visible distance of the directional shadows in metres.
    pub shadow_distance_m: f32,
    /// Width and height of a directional shadow texture in pixels.
    pub shadow_map_size: usize,
    /// Edge smoothing.
    pub antialiasing: Antialiasing,
    /// Screen-space ambient occlusion.
    pub ssao: bool,
    /// Bloom around bright surfaces (lamp halos).
    pub bloom: bool,
    /// Distance fog and haze from the weather.
    pub fog: bool,
    /// Camera motion blur.
    pub motion_blur: bool,
    /// Cars whose headlights cast real light (the nearest ones), 0 through 8.
    pub headlight_cars: u8,
}

impl GraphicsProfile {
    /// Check every value is in its supported range.
    pub fn validate(&self) -> Result<(), String> {
        if !self.draw_distance_m.is_finite()
            || !(100.0..=5_000.0).contains(&self.draw_distance_m)
            || !self.shadow_distance_m.is_finite()
            || !(8.0..=self.draw_distance_m).contains(&self.shadow_distance_m)
            || !(1..=4).contains(&self.shadow_cascades)
            || !matches!(self.shadow_map_size, 512 | 1024 | 2048 | 4096)
            || self.headlight_cars > 8
        {
            return Err("Параметры графики вне диапазона".into());
        }
        Ok(())
    }

    /// SSAO as it can actually run: multisampling switches it off.
    pub fn effective_ssao(&self) -> bool {
        self.ssao && self.antialiasing != Antialiasing::Msaa4
    }

    /// The preset these values equal, if any.
    pub fn preset_of(&self, presets: &[Self; 4]) -> Option<GraphicsPreset> {
        GraphicsPreset::ALL
            .into_iter()
            .find(|preset| presets[*preset as usize] == *self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Presets {
    version: u16,
    low: GraphicsProfile,
    medium: GraphicsProfile,
    high: GraphicsProfile,
    ultra: GraphicsProfile,
}

const MAX_SOURCE_BYTES: u64 = 16 * 1024;

/// Bundled presets, the fallback when the data file is unreadable.
pub fn bundled() -> Result<[GraphicsProfile; 4], String> {
    decode_all(include_bytes!("../../../../data/graphics-presets.ron"))
}

/// Load all four presets from the editable definitions.
pub fn load_all(path: &Path) -> Result<[GraphicsProfile; 4], String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("Пресеты графики {}: {error}", path.display()))?;
    decode_all(&bytes)
}

fn decode_all(bytes: &[u8]) -> Result<[GraphicsProfile; 4], String> {
    if bytes.len() as u64 > MAX_SOURCE_BYTES {
        return Err("Файл пресетов графики больше 16 КиБ".into());
    }
    let definitions: Presets = ron::de::from_bytes(bytes).map_err(|error| error.to_string())?;
    if definitions.version != 2 {
        return Err("Неподдерживаемая версия пресетов графики".into());
    }
    let all = [
        definitions.low,
        definitions.medium,
        definitions.high,
        definitions.ultra,
    ];
    for profile in &all {
        profile.validate()?;
    }
    Ok(all)
}
