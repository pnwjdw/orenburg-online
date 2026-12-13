//! Character looks (outfit, colouring, figure and face) kept by the server per
//! character name and persisted between sessions.

use bevy_ecs::prelude::Resource;
use oren_persist::{CopyKind, FileStorage, Storage, StorageKey, ValidatedBytes};
use oren_shared::{CharacterLook, Validate};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "looks.ron";
const LIMIT: usize = 4 * 1024 * 1024;

/// Looks by character name; `dirty` after any accepted change.
#[derive(Resource, Default, Debug, Clone, PartialEq)]
pub struct LookBook {
    /// Saved looks.
    pub looks: BTreeMap<String, CharacterLook>,
    /// Changed since the last save.
    pub dirty: bool,
}

fn decode(bytes: &[u8]) -> Result<BTreeMap<String, CharacterLook>, String> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    let looks: BTreeMap<String, CharacterLook> =
        ron::from_str(text).map_err(|error| error.to_string())?;
    if looks.len() > 10_000 {
        return Err("слишком много персонажей".into());
    }
    for (name, look) in &looks {
        if name.is_empty() || name.chars().count() > 32 {
            return Err("недопустимое имя персонажа".into());
        }
        look.validate().map_err(|error| error.to_string())?;
    }
    Ok(looks)
}

/// Load saved looks from `root` (primary file, then its validated backup).
pub fn load(root: &Path) -> BTreeMap<String, CharacterLook> {
    let Ok(storage) = FileStorage::open(root) else {
        return BTreeMap::new();
    };
    let Ok(key) = StorageKey::new(FILE) else {
        return BTreeMap::new();
    };
    for copy in [CopyKind::Primary, CopyKind::Backup] {
        if let Ok(Some(bytes)) = storage.read(&key, copy, LIMIT)
            && let Ok(looks) = decode(&bytes)
        {
            return looks;
        }
    }
    BTreeMap::new()
}

/// Atomically save looks under `root`, keeping the previous generation as backup.
pub fn save(
    root: &Path,
    looks: &BTreeMap<String, CharacterLook>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut storage = FileStorage::open(root)?;
    let key = StorageKey::new(FILE)?;
    let text = ron::ser::to_string_pretty(looks, ron::ser::PrettyConfig::default())?;
    let current = ValidatedBytes::new(text.into_bytes(), |bytes| decode(bytes).map(|_| ()))?;
    let previous = storage
        .read(&key, CopyKind::Primary, LIMIT)?
        .and_then(|bytes| ValidatedBytes::new(bytes, |bytes| decode(bytes).map(|_| ())).ok());
    storage.commit(&key, &current, previous.as_ref())?;
    Ok(())
}
