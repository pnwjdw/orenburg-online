//! Explicit playback semantics and pinned canonical banks for the authored library.

use super::Definition;
use bevy_ecs::prelude::Resource;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Read, path::Path};

const MAXIMUM_BYTES: usize = 64 * 1024;
const CLIP_COUNT: usize = 108;

/// Playback behavior is data, never inferred from a clip name or equal endpoints.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum PlaybackPolicy {
    /// Repeat an authored cycle at its real duration.
    Loop,
    /// Play the whole source once and retain its final key while fading out.
    OneShot,
    /// Hold the authored static pose at source time zero, including zero-length clips.
    Pose,
}

/// The canonical source and semantic behavior of one uniquely named authored clip.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClipPolicy {
    /// Exact prepared GLB animation name.
    pub name: String,
    /// Slash-separated GLB path relative to the assets directory.
    pub bank_path: String,
    /// SHA-256 of that prepared canonical bank.
    pub bank_sha256: String,
    /// Explicit repeat, endpoint or static-pose behavior.
    pub playback: PlaybackPolicy,
    /// A deliberate T-pose control, excluded from gameplay-action interruption counts.
    pub calibration: bool,
}

/// Validated, alphabetically ordered policy for all 108 canonical authored clips.
#[derive(Clone, Debug, Deserialize, Serialize, Resource)]
#[serde(deny_unknown_fields)]
pub struct LibraryPolicy {
    /// Schema version, distinct from the protocol and locomotion definitions.
    pub version: u16,
    clips: Vec<ClipPolicy>,
}

impl LibraryPolicy {
    /// Read one bounded policy file; malformed data never installs a partial policy.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|error| error.to_string())?
            .take(MAXIMUM_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        let text = std::str::from_utf8(&bytes).map_err(|error| error.to_string())?;
        Self::from_ron(text)
    }

    /// Load local data with an explicit diagnostic if the packaged recovery copy is needed.
    pub fn load_or_bundled(directory: &Path) -> Result<(Self, Option<String>), String> {
        match Self::load(&directory.join("animation-library.ron")) {
            Ok(policy) => Ok((policy, None)),
            Err(error) => Ok((
                Self::bundled()?,
                Some(format!(
                    "Каталог анимаций: {error}; загружена встроенная политика"
                )),
            )),
        }
    }

    /// Load the role and library definitions atomically, recovering both if they conflict.
    pub fn load_with_definition_or_bundled(
        directory: &Path,
    ) -> Result<(Definition, Self, Vec<String>), String> {
        let (definition, definition_warning) = Definition::load_or_bundled(directory)?;
        let (policy, policy_warning) = Self::load_or_bundled(directory)?;
        let warnings = [definition_warning, policy_warning]
            .into_iter()
            .flatten()
            .collect();
        Self::reconcile(definition, policy, warnings)
    }

    fn reconcile(
        definition: Definition,
        policy: Self,
        mut warnings: Vec<String>,
    ) -> Result<(Definition, Self, Vec<String>), String> {
        if let Err(error) = policy.validate_bindings(&definition) {
            let definition = Definition::bundled()?;
            let policy = Self::bundled()?;
            policy.validate_bindings(&definition)?;
            warnings.push(format!(
                "Несовместимые определения анимаций: {error}; оба определения восстановлены из встроенной пары"
            ));
            return Ok((definition, policy, warnings));
        }
        Ok((definition, policy, warnings))
    }

    /// Parse and validate a complete policy before making it visible to playback.
    pub fn from_ron(text: &str) -> Result<Self, String> {
        if text.len() > MAXIMUM_BYTES {
            return Err("Политика каталога анимаций превышает64КиБ".into());
        }
        let policy: Self = ron::from_str(text).map_err(|error| error.to_string())?;
        policy.validate()?;
        Ok(policy)
    }

    /// Packaged policy, subject to the same validation as the external file.
    pub fn bundled() -> Result<Self, String> {
        Self::from_ron(include_str!("../../../../data/animation-library.ron"))
    }

    /// Every canonical clip in deterministic name order.
    pub fn clips(&self) -> impl ExactSizeIterator<Item = &ClipPolicy> {
        self.clips.iter()
    }

    /// Find an explicit policy; unknown names have no guessed playback behavior.
    pub fn clip(&self, name: &str) -> Option<&ClipPolicy> {
        self.clips
            .binary_search_by(|clip| clip.name.as_str().cmp(name))
            .ok()
            .map(|index| &self.clips[index])
    }

    /// Check the bounded schema, safe paths, unique names and explicit calibration controls.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.clips.len() != CLIP_COUNT {
            return Err("Неверная версия или состав каталога анимаций".into());
        }
        let mut previous: Option<&str> = None;
        let mut bank_hashes = BTreeMap::new();
        let mut controls = 0;
        for clip in &self.clips {
            let expected_control = matches!(clip.name.as_str(), "A_TPose" | "KayKit/T-Pose");
            if clip.name.is_empty()
                || clip.name.len() > 128
                || clip.name.chars().any(char::is_control)
                || previous.is_some_and(|name| name >= clip.name.as_str())
                || !clip.bank_path.starts_with("characters/animations/")
                || !clip.bank_path.ends_with(".glb")
                || clip.bank_path.len() > 256
                || clip.bank_path.contains([':', '\\'])
                || clip.bank_path.chars().any(char::is_control)
                || clip
                    .bank_path
                    .split('/')
                    .any(|part| part.is_empty() || matches!(part, "." | ".."))
                || clip.bank_sha256.len() != 64
                || !clip
                    .bank_sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || clip.calibration != expected_control
                || (clip.calibration && clip.playback != PlaybackPolicy::Pose)
            {
                return Err(format!("Некорректная политика клипа {}", clip.name));
            }
            if let Some(hash) = bank_hashes.insert(&clip.bank_path, &clip.bank_sha256)
                && hash != &clip.bank_sha256
            {
                return Err(format!("Разные хеши одного банка {}", clip.bank_path));
            }
            previous = Some(&clip.name);
            controls += usize::from(clip.calibration);
        }
        if controls != 2 {
            return Err("В каталоге должны быть оба калибровочных T-контроля".into());
        }
        Ok(())
    }

    /// Reconcile the 13 locomotion roles with the complete authored-library policy.
    pub fn validate_bindings(&self, definition: &Definition) -> Result<(), String> {
        for binding in &definition.bindings {
            let clip = self
                .clip(&binding.clip)
                .ok_or_else(|| format!("В политике нет движения {}", binding.clip))?;
            let expected = if binding.looped {
                PlaybackPolicy::Loop
            } else {
                PlaybackPolicy::OneShot
            };
            if clip.playback != expected || clip.calibration {
                return Err(format!("Противоречивая политика движения {}", binding.clip));
            }
        }
        Ok(())
    }

    /// Verify canonical name/path/hash triples resolved by the asset catalog or independent reader.
    pub fn validate_catalog<'a>(
        &self,
        canonical: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for (name, bank, hash) in canonical {
            let Some(clip) = self.clip(name) else {
                return Err(format!("В политике нет готового клипа {name}"));
            };
            if !seen.insert(name) || clip.bank_path != bank || clip.bank_sha256 != hash {
                return Err(format!("Не совпадает канонический источник клипа {name}"));
            }
        }
        if seen.len() != self.clips.len() {
            return Err("Политика не совпадает с полным готовым каталогом".into());
        }
        Ok(())
    }
}
