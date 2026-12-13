use crate::EngineSound;
use serde::Deserialize;
use std::{collections::BTreeMap, error::Error, fmt};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
enum EngineKind {
    #[serde(rename = "P")]
    Petrol,
    #[serde(rename = "D")]
    Diesel,
    #[serde(rename = "E")]
    Electric,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
enum AcousticHint {
    Electric,
    F4,
    F6,
    I4,
    I5,
    I6,
    Rotary,
    TruckI6,
    V4,
    V6,
    V8,
    V10,
    V12,
    W12,
    W16,
}

impl AcousticHint {
    fn firing_pulses(self) -> Option<u8> {
        Some(match self {
            Self::F4 | Self::I4 | Self::V4 => 4,
            Self::I5 => 5,
            Self::F6 | Self::I6 | Self::TruckI6 | Self::V6 => 6,
            Self::V8 => 8,
            Self::V10 => 10,
            Self::V12 | Self::W12 => 12,
            Self::W16 => 16,
            Self::Electric | Self::Rotary => return None,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    id: String,
    model_sha256: String,
    kind: EngineKind,
    #[serde(default)]
    acoustic_hint: Option<AcousticHint>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u32,
    vehicles: Vec<Row>,
}

struct BoundVoice {
    model_sha256: String,
    sound: EngineSound,
}

/// The engine roster contains an invalid document or model identity.
#[derive(Debug)]
pub enum EngineCatalogError {
    /// The source file does not have the expected RON schema.
    Parse(ron::error::SpannedError),
    /// The roster is empty, oversized, or uses an unsupported schema version.
    Definition,
    /// The named vehicle has an invalid identity or incompatible acoustic family.
    Vehicle(String),
    /// The named vehicle already has an engine entry.
    Duplicate(String),
}

impl fmt::Display for EngineCatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => {
                write!(formatter, "Не удалось прочитать профили двигателя: {error}")
            }
            Self::Definition => formatter.write_str("Неверный состав профилей двигателя"),
            Self::Vehicle(id) => write!(formatter, "Неверный профиль двигателя «{id}»"),
            Self::Duplicate(id) => write!(formatter, "Повтор профиля двигателя «{id}»"),
        }
    }
}

impl Error for EngineCatalogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Parse(error) => Some(error),
            Self::Definition | Self::Vehicle(_) | Self::Duplicate(_) => None,
        }
    }
}

/// Engine voices bound to their canonical vehicle IDs and exact stock model digests.
pub struct EngineCatalog(BTreeMap<String, BoundVoice>);

impl EngineCatalog {
    /// Load the engine roster. An incompatible acoustic hint never changes the propulsion type.
    pub fn from_ron(source: &str) -> Result<Self, EngineCatalogError> {
        if source.len() > 2 * 1024 * 1024 {
            return Err(EngineCatalogError::Definition);
        }
        let data: Definition = ron::from_str(source).map_err(EngineCatalogError::Parse)?;
        if data.version != 1 || data.vehicles.is_empty() {
            return Err(EngineCatalogError::Definition);
        }
        let mut vehicles = BTreeMap::new();
        for row in data.vehicles {
            let electric = row.kind == EngineKind::Electric;
            if row.id.is_empty()
                || !row.id.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'_' | b'-')
                })
                || row.model_sha256.len() != 64
                || !row
                    .model_sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || row
                    .acoustic_hint
                    .is_some_and(|hint| (hint == AcousticHint::Electric) != electric)
            {
                return Err(EngineCatalogError::Vehicle(row.id));
            }
            let sound = if electric {
                EngineSound::Electric
            } else {
                EngineSound::Combustion {
                    firing_pulses: row.acoustic_hint.and_then(AcousticHint::firing_pulses),
                    diesel: row.kind == EngineKind::Diesel,
                }
            };
            match vehicles.entry(row.id) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(BoundVoice {
                        model_sha256: row.model_sha256,
                        sound,
                    });
                }
                std::collections::btree_map::Entry::Occupied(entry) => {
                    return Err(EngineCatalogError::Duplicate(entry.key().to_owned()));
                }
            }
        }
        Ok(Self(vehicles))
    }

    /// Resolve only the exact model revision named by an authoritative vehicle snapshot.
    pub fn sound(&self, id: &str, model_sha256: &str) -> Option<EngineSound> {
        self.0
            .get(id)
            .filter(|row| row.model_sha256 == model_sha256)
            .map(|row| row.sound)
    }
}
