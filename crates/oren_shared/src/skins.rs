//! Stable appearance identities and an authoritative, rendering-independent catalog.

use crate::{Permission, ProtocolError, Validate};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, num::NonZeroU16};

const MAX_SKIN_ID: u16 = 4_096;
const MAX_CATALOG_SKINS: usize = MAX_SKIN_ID as usize;

/// A former stock appearance key that resolves to an exact reviewed source.
pub struct SkinAlias {
    /// Numeric key preserved for commands and older records.
    pub previous_id: u16,
    /// Original catalogue name owned by that retired key.
    pub previous_name: &'static str,
    /// ID of the sole visible choice.
    pub canonical_id: u16,
    /// Name required on the canonical row before resolving an old key.
    pub canonical_name: &'static str,
}

/// Stock models whose prepared meshes, textures, rigs and poses match exactly.
pub const REVIEWED_SKIN_ALIASES: [SkinAlias; 2] = [
    SkinAlias {
        previous_id: 198,
        previous_name: "fsin_girl_1",
        canonical_id: 196,
        canonical_name: "fsin_girl1",
    },
    SkinAlias {
        previous_id: 199,
        previous_name: "fsin_girl_2",
        canonical_id: 197,
        canonical_name: "fsin_girl2",
    },
];

/// A nonzero appearance identity, independent of a character or entity identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct SkinId(NonZeroU16);
impl SkinId {
    /// Construct one of the bounded catalog identities.
    pub const fn new(value: u16) -> Option<Self> {
        if value > MAX_SKIN_ID {
            return None;
        }
        match NonZeroU16::new(value) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
    /// Return the portable wire representation.
    pub const fn get(self) -> u16 {
        self.0.get()
    }

    /// The original six development skins are reserved for administrators.
    pub fn selectable_by(self, permission: Permission) -> bool {
        permission == Permission::Dev || self.get() > 6
    }
}
impl Default for SkinId {
    fn default() -> Self {
        Self(NonZeroU16::MIN)
    }
}
impl TryFrom<u16> for SkinId {
    type Error = ProtocolError;
    fn try_from(value: u16) -> Result<Self, Self::Error> {
        Self::new(value).ok_or(ProtocolError::InvalidInput("ID скина"))
    }
}
impl From<SkinId> for u16 {
    fn from(value: SkinId) -> Self {
        value.get()
    }
}

/// Player-facing catalog metadata; source files and render objects never enter simulation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinDefinition {
    /// Stable appearance key.
    pub id: SkinId,
    /// Localized name shared by commands and the selection menu.
    pub name: String,
}

/// Versioned appearance choices applied atomically by the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinCatalog {
    /// Definition schema version.
    pub version: u16,
    /// At least six distinct choices, including the stable default identity.
    pub skins: Vec<SkinDefinition>,
}
impl SkinCatalog {
    /// Decode an editable catalog before replacing any live state.
    pub fn from_ron(text: &str) -> Result<Self, ProtocolError> {
        let catalog: Self =
            ron::from_str(text).map_err(|error| ProtocolError::Codec(error.to_string()))?;
        catalog.validate()?;
        Ok(catalog)
    }
    /// Defaults compiled from the same authored file, without generated asset dependencies.
    pub fn bundled() -> Result<Self, ProtocolError> {
        Self::from_ron(include_str!("../../../data/skins.ron"))
    }
    /// Encode the validated catalog in the editable on-disk format.
    pub fn to_ron(&self) -> Result<String, ProtocolError> {
        self.validate()?;
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|error| ProtocolError::Codec(error.to_string()))
    }
    /// Find an authoritative appearance by identity, including retired stock keys.
    pub fn find(&self, id: SkinId) -> Option<&SkinDefinition> {
        self.skins.iter().find(|skin| skin.id == id).or_else(|| {
            let alias = REVIEWED_SKIN_ALIASES
                .iter()
                .find(|entry| entry.previous_id == id.get())?;
            self.skins.iter().find(|skin| {
                skin.id.get() == alias.canonical_id && skin.name == alias.canonical_name
            })
        })
    }

    /// Stable first skin among the entries the assigned role can select.
    pub fn starter_for(&self, permission: Permission) -> Option<SkinId> {
        self.skins
            .iter()
            .map(|skin| skin.id)
            .filter(|id| id.selectable_by(permission))
            .min()
    }
}
impl Validate for SkinCatalog {
    fn validate(&self) -> Result<(), ProtocolError> {
        let mut ids = BTreeSet::new();
        if self.version != 1
            || !(6..=MAX_CATALOG_SKINS).contains(&self.skins.len())
            || self.find(SkinId::default()).is_none()
            || self.skins.iter().any(|skin| {
                !ids.insert(skin.id)
                    || skin.name.trim().is_empty()
                    || skin.name.chars().count() > 64
                    || skin.name.chars().any(char::is_control)
            })
        {
            return Err(ProtocolError::InvalidInput("каталог скинов"));
        }
        Ok(())
    }
}
