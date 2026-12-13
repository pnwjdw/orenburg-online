//! Exact revision-bound names for authoritatively checked pedestrian travel.

use super::{Target, valid_sha256};
use crate::SimError;
use bevy_ecs::prelude::Resource;
use oren_mapgen::storage::{MapStorage, TileEntry};
use oren_shared::{MAX_MESSAGE_CHARACTERS, MAX_SERVER_TEXT_CHARACTERS};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_TARGET_CHARACTERS: usize = MAX_MESSAGE_CHARACTERS - "/tp ".len();
const LIST_PREFIX: &str = "Доступные места. ";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlaceCatalog {
    version: u16,
    source_sha256: String,
    places: Vec<MapPlace>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapPlace {
    id: String,
    name_ru: String,
    aliases: Vec<String>,
    spawn_xz: [f32; 2],
    owner_tile: [i32; 2],
    revisions: Vec<Revision>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    map_index_sha256: String,
    owner_tile_sha256: String,
}

#[derive(Debug, Default, Resource)]
pub(crate) struct MapPlaces {
    places: Vec<MapPlace>,
    names: BTreeMap<String, usize>,
}

impl MapPlace {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn name(&self) -> &str {
        &self.name_ru
    }

    pub(crate) fn spawn_xz(&self) -> [f32; 2] {
        self.spawn_xz
    }

    fn list_label(&self) -> String {
        format!("{} [{}]", self.name(), self.id())
    }

    fn labels(&self) -> impl Iterator<Item = &str> {
        [self.id.as_str(), self.name_ru.as_str()]
            .into_iter()
            .chain(self.aliases.iter().map(String::as_str))
    }

    fn target(&self) -> Result<Target, SimError> {
        Target::new(self.spawn_xz)
            .map_err(|_| catalog_error(format!("Недопустимая точка {}", self.id)))
    }

    fn verify(&self) -> Result<(), SimError> {
        let tile = self.target()?.tile;
        if self.id.len() > MAX_TARGET_CHARACTERS
            || self
                .id
                .as_bytes()
                .first()
                .is_none_or(|b| !b.is_ascii_lowercase())
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
            || self.owner_tile != [tile.x, tile.z]
            || self.revisions.is_empty()
        {
            return Err(catalog_error(format!(
                "Идентификатор, тайл или список карт для {}",
                self.id
            )));
        }
        let mut maps = BTreeSet::new();
        for revision in &self.revisions {
            if !valid_sha256(&revision.map_index_sha256)
                || !valid_sha256(&revision.owner_tile_sha256)
                || !maps.insert(revision.map_index_sha256.as_str())
            {
                return Err(catalog_error(format!(
                    "Повтор или неверный SHA-256 карты и тайла для {}",
                    self.id
                )));
            }
        }
        Ok(())
    }
}

impl PlaceCatalog {
    pub(crate) fn bundled() -> Result<Self, SimError> {
        Self::from_ron(include_str!("../../../../../data/map-places.ron"))
    }

    pub(crate) fn from_ron(text: &str) -> Result<Self, SimError> {
        let catalog: Self =
            ron::from_str(text).map_err(|error| catalog_error(error.to_string()))?;
        if catalog.version != 1 || !valid_sha256(&catalog.source_sha256) {
            return Err(catalog_error("Версия или SHA-256 исходной выгрузки"));
        }
        let mut labels = BTreeSet::new();
        for place in &catalog.places {
            place.verify()?;
            for label in place.labels() {
                let key = label_key(label)
                    .ok_or_else(|| catalog_error(format!("Недопустимое имя {}", place.id)))?;
                if !labels.insert(key) {
                    return Err(catalog_error(format!(
                        "Повтор имени или псевдонима {label}"
                    )));
                }
            }
        }
        let list_chars = LIST_PREFIX.chars().count()
            + catalog
                .places
                .iter()
                .map(|place| place.list_label().chars().count())
                .sum::<usize>()
            + 2 * catalog.places.len().saturating_sub(1);
        if list_chars > MAX_SERVER_TEXT_CHARACTERS {
            return Err(catalog_error("Список мест слишком длинный"));
        }
        Ok(catalog)
    }

    /// Filter the catalog against the exact index already admitted for physics.
    pub(crate) fn bind(&self, map: &MapStorage) -> Result<MapPlaces, SimError> {
        self.bind_index(
            map.index_sha256(),
            &map.index().source.sha256,
            &map.index().tiles,
        )
    }

    fn bind_index(
        &self,
        map_sha: &str,
        source_sha: &str,
        tiles: &[TileEntry],
    ) -> Result<MapPlaces, SimError> {
        let mut bound = MapPlaces::default();
        for place in &self.places {
            let Some(revision) = place
                .revisions
                .iter()
                .find(|pin| pin.map_index_sha256 == map_sha)
            else {
                continue;
            };
            let tile = place.target()?.tile;
            let verified = source_sha == self.source_sha256
                && tiles
                    .binary_search_by_key(&tile, TileEntry::id)
                    .is_ok_and(|i| tiles[i].sha256 == revision.owner_tile_sha256);
            if !verified {
                return Err(catalog_error(format!(
                    "Индекс карты не подтверждает исходную выгрузку или тайл места {}",
                    place.id
                )));
            }
            let index = bound.places.len();
            for label in place.labels() {
                let key =
                    label_key(label).ok_or(SimError::Invariant("validated map place label"))?;
                bound.names.insert(key, index);
            }
            bound.places.push(place.clone());
        }
        Ok(bound)
    }
}

impl MapPlaces {
    pub(crate) fn entries(&self) -> &[MapPlace] {
        &self.places
    }

    pub(crate) fn summary(&self) -> String {
        if self.entries().is_empty() {
            return "Для этой карты нет известных мест.".into();
        }
        let labels = self
            .entries()
            .iter()
            .map(MapPlace::list_label)
            .collect::<Vec<_>>()
            .join(", ");
        format!("{LIST_PREFIX}{labels}")
    }

    /// Resolve the rest of a text argument, including an optional pair of quotes.
    pub(crate) fn resolve(&self, text: &str) -> Option<&MapPlace> {
        let trimmed = text.trim();
        let label = if let Some(quoted) = trimmed.strip_prefix('"') {
            quoted.strip_suffix('"')?
        } else {
            trimmed
        };
        let key = label_key(label)?;
        self.places.get(*self.names.get(&key)?)
    }
}

fn label_key(text: &str) -> Option<String> {
    if text.chars().count() > MAX_TARGET_CHARACTERS
        || text.contains('"')
        || text.chars().any(char::is_control)
    {
        return None;
    }
    let key = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!key.is_empty()).then_some(key)
}

fn catalog_error(reason: impl std::fmt::Display) -> SimError {
    SimError::Definition(format!("Каталог мест карты. {reason}"))
}
