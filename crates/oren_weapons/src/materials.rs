//! Validated material responses shared by bullets, footsteps, tyres and impacts.
use crate::ballistics::{Effect, Material};
use serde::Deserialize;
use std::collections::BTreeMap;
use thiserror::Error;

const MAX_BYTES: usize = 32 * 1024;
const MAX_MATERIALS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMaterial {
    id: String,
    penetration: Option<f32>,
    thickness: f32,
    effect: Effect,
    ricochet: f32,
    decal_seconds: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBinding {
    name: String,
    material: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCatalog {
    version: u16,
    fallback: String,
    materials: Vec<RawMaterial>,
    /// What each named training-ground body is made of, for bullets.
    #[serde(default)]
    arena: Vec<RawBinding>,
}

/// Rejected material data.
#[derive(Debug, Error)]
pub enum MaterialError {
    /// Input larger than a material catalog may be.
    #[error("Слишком большой каталог материалов")]
    Size,
    /// Invalid RON or unknown field.
    #[error("Некорректная схема материалов: {0}")]
    Format(#[from] ron::error::SpannedError),
    /// Unsupported version.
    #[error("Неподдерживаемая версия материалов: {0}")]
    Version(u16),
    /// Invalid identifier or value.
    #[error("Некорректный материал: {0}")]
    Material(String),
    /// The fallback material is missing.
    #[error("Нет запасного материала")]
    Fallback,
}

/// Immutable material catalog.
#[derive(Clone, Debug)]
pub struct MaterialCatalog {
    fallback: String,
    materials: BTreeMap<String, Material>,
    arena: BTreeMap<String, String>,
}

impl MaterialCatalog {
    /// Read and validate a catalog.
    pub fn from_ron(text: &str) -> Result<Self, MaterialError> {
        if text.len() > MAX_BYTES {
            return Err(MaterialError::Size);
        }
        let raw: RawCatalog = ron::from_str(text)?;
        if raw.version != 1 {
            return Err(MaterialError::Version(raw.version));
        }
        if raw.materials.len() > MAX_MATERIALS {
            return Err(MaterialError::Size);
        }
        let mut materials = BTreeMap::new();
        for m in raw.materials {
            let valid_id = (1..=32).contains(&m.id.len())
                && m.id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            let valid_values = m.thickness.is_finite()
                && (0.0..=2.0).contains(&m.thickness)
                && (0.0..=1.0).contains(&m.ricochet)
                && m.decal_seconds.is_finite()
                && (0.0..=600.0).contains(&m.decal_seconds)
                && m.penetration
                    .is_none_or(|p| p.is_finite() && p > 0.0 && p <= 1.0);
            if !valid_id || !valid_values {
                return Err(MaterialError::Material(m.id));
            }
            let material = Material {
                penetration: m.penetration,
                thickness: m.thickness,
                effect: m.effect,
                ricochet: m.ricochet,
                decal_seconds: m.decal_seconds,
            };
            if materials.insert(m.id.clone(), material).is_some() {
                return Err(MaterialError::Material(m.id));
            }
        }
        if !materials.contains_key(&raw.fallback) {
            return Err(MaterialError::Fallback);
        }
        let mut arena = BTreeMap::new();
        if raw.arena.len() > MAX_MATERIALS {
            return Err(MaterialError::Size);
        }
        for binding in raw.arena {
            let valid_name = (1..=64).contains(&binding.name.len());
            if !valid_name
                || !materials.contains_key(&binding.material)
                || arena
                    .insert(binding.name.clone(), binding.material)
                    .is_some()
            {
                return Err(MaterialError::Material(binding.name));
            }
        }
        Ok(Self {
            fallback: raw.fallback,
            materials,
            arena,
        })
    }

    /// Material by identifier, or the fallback with its identifier.
    pub fn resolve<'a>(&'a self, id: &'a str) -> (&'a str, Material) {
        match self.materials.get_key_value(id) {
            Some((key, material)) => (key.as_str(), *material),
            None => (
                self.fallback.as_str(),
                self.materials
                    .get(&self.fallback)
                    .copied()
                    .unwrap_or(Material {
                        penetration: None,
                        thickness: 0.2,
                        effect: Effect::Dust,
                        ricochet: 0.0,
                        decal_seconds: 30.0,
                    }),
            ),
        }
    }

    /// Material of a named training-ground body, when bound.
    pub fn arena(&self, name: &str) -> Option<&str> {
        self.arena.get(name).map(String::as_str)
    }

    /// Number of materials.
    pub fn len(&self) -> usize {
        self.materials.len()
    }

    /// The catalog has no materials (never true for a validated catalog).
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }
}
