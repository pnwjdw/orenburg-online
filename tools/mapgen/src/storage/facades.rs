//! Verified optional facade geometry beside an immutable base map index.

use super::{
    MapStorage, TileEntry, digest, invalid, publish_file, read_file, valid_digest,
    verified_directory,
};
use crate::{
    chunks::ChunkId,
    facade_geometry::{Feature, FeatureKey, PanelVertex},
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

mod codec;
mod config;
mod producer;

pub use config::FacadeConfig;

const VERSION: u16 = 1;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TILES: usize = 32_768;
const MAX_RECORDS: usize = 32_768;

/// One tile's portion of a source opening, retaining its owner, wall and full UV coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FacadeRecord {
    /// Tile-independent panel identity.
    pub key: FeatureKey,
    /// Two outward triangles, given in global millimetres and complete-panel UV.
    pub triangles: [[PanelVertex; 3]; 2],
}

/// Bounded facade geometry for one existing base-map tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacadeTile {
    /// Corresponding base-map chunk.
    pub id: ChunkId,
    /// Panel records sorted strictly by original identity.
    pub records: Vec<FacadeRecord>,
}

impl FacadeTile {
    /// Clip layout features to this chunk. Pass features for relevant original buildings only.
    pub fn clip<'a>(
        id: ChunkId,
        features: impl IntoIterator<Item = &'a Feature>,
    ) -> io::Result<Self> {
        let mut tile = Self {
            id,
            records: Vec::new(),
        };
        for feature in features {
            tile.push_clipped(feature)?;
        }
        tile.finish()
    }

    fn push_clipped(&mut self, feature: &Feature) -> io::Result<()> {
        if let Some(triangles) = feature.clip_to_tile(self.id) {
            if self.records.len() == MAX_RECORDS {
                return Err(invalid("Слишком много фасадных панелей в тайле"));
            }
            self.records.push(FacadeRecord {
                key: feature.key,
                triangles,
            });
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<Self> {
        self.records.sort_unstable_by_key(|record| record.key);
        codec::validate_order(&self.records)?;
        Ok(self)
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FacadeIndex {
    version: u16,
    map_index_sha256: String,
    tiles: Vec<TileEntry>,
}

impl FacadeIndex {
    fn validate(&self, map: &MapStorage) -> io::Result<()> {
        if self.version != VERSION || self.map_index_sha256 != map.index_sha256() {
            return Err(invalid(
                "Фасады предназначены для другой версии или индекса карты",
            ));
        }
        if self.tiles.len() > MAX_TILES
            || self
                .tiles
                .windows(2)
                .any(|pair| pair[0].id() >= pair[1].id())
        {
            return Err(invalid("Некорректный порядок фасадных тайлов"));
        }
        for tile in &self.tiles {
            if !valid_digest(&tile.sha256)
                || !codec::valid_size(tile.bytes)
                || !has_map_tile(map, tile.id())
            {
                return Err(invalid("Некорректная запись фасадного тайла"));
            }
        }
        Ok(())
    }
}

/// An authenticated facade index with on-demand reads of individual verified chunks.
#[derive(Debug)]
pub struct FacadeStorage {
    dir: PathBuf,
    index: FacadeIndex,
    index_sha256: String,
    index_bytes: u64,
}

impl FacadeStorage {
    /// Publish a deterministic, SHA-addressed facade index after its immutable tiles.
    /// Supply nonempty tiles in increasing chunk order; the iterator may build them lazily.
    pub fn publish(
        root: impl AsRef<Path>,
        map: &MapStorage,
        tiles: impl IntoIterator<Item = io::Result<FacadeTile>>,
    ) -> io::Result<Self> {
        let dir = verified_directory(&layer_dir(root.as_ref(), map), true)?;
        let mut index = FacadeIndex {
            version: VERSION,
            map_index_sha256: map.index_sha256().to_owned(),
            tiles: Vec::new(),
        };
        for tile in tiles {
            let tile = tile?;
            if index.tiles.len() == MAX_TILES
                || index.tiles.last().is_some_and(|last| last.id() >= tile.id)
                || !has_map_tile(map, tile.id)
            {
                return Err(invalid(
                    "Некорректный порядок или координата фасадного тайла",
                ));
            }
            let data = codec::encode(&tile)?;
            let entry = TileEntry {
                x: tile.id.x,
                z: tile.id.z,
                bytes: data.len() as u64,
                sha256: digest(&data),
            };
            publish_file(&dir.path, &tile_name(&entry), &data)?;
            index.tiles.push(entry);
        }
        index.validate(map)?;
        let data = serde_json::to_vec_pretty(&index).map_err(io::Error::other)?;
        if data.len() as u64 > MAX_INDEX_BYTES {
            return Err(invalid("Индекс фасадов слишком велик"));
        }
        let index_sha256 = digest(&data);
        publish_file(&dir.path, &index_name(&index_sha256), &data)?;
        Ok(Self {
            dir: dir.path,
            index,
            index_sha256,
            index_bytes: data.len() as u64,
        })
    }

    /// Open the pinned facade index for this exact base map without reading its chunk files.
    pub fn open(
        root: impl AsRef<Path>,
        map: &MapStorage,
        expected_index_sha256: &str,
    ) -> io::Result<Self> {
        if !valid_digest(expected_index_sha256) {
            return Err(invalid("Ожидался точный SHA-256 индекса фасадов"));
        }
        let dir = verified_directory(&layer_dir(root.as_ref(), map), false)?;
        let data = read_file(
            &dir.path.join(index_name(expected_index_sha256)),
            None,
            MAX_INDEX_BYTES,
        )?;
        if digest(&data) != expected_index_sha256 {
            return Err(invalid("SHA-256 индекса фасадов не совпадает"));
        }
        let index: FacadeIndex = serde_json::from_slice(&data)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        index.validate(map)?;
        Ok(Self {
            dir: dir.path,
            index,
            index_sha256: expected_index_sha256.to_owned(),
            index_bytes: data.len() as u64,
        })
    }

    /// Whether this authenticated index was opened for the same base-map index.
    pub fn is_for_map(&self, map: &MapStorage) -> bool {
        self.index.map_index_sha256 == map.index_sha256()
    }

    /// SHA-256 of the exact authenticated facade index bytes.
    pub fn index_sha256(&self) -> &str {
        &self.index_sha256
    }

    /// Size of the exact authenticated facade index bytes.
    pub fn index_bytes(&self) -> u64 {
        self.index_bytes
    }

    /// Path to the exact immutable facade index.
    pub fn index_path(&self) -> PathBuf {
        self.dir.join(index_name(&self.index_sha256))
    }

    /// Ordered facade tile digests and sizes. A base-map tile may have no facade entry.
    pub fn tiles(&self) -> &[TileEntry] {
        &self.index.tiles
    }

    /// Path of one tile named by the validated facade index.
    pub fn tile_path(&self, id: ChunkId) -> Option<PathBuf> {
        self.entry(id).map(|entry| self.dir.join(tile_name(entry)))
    }

    /// Read and verify only this facade chunk. Absence means there are no recorded panels.
    pub fn load_tile(&self, id: ChunkId) -> io::Result<Option<FacadeTile>> {
        let Some(entry) = self.entry(id) else {
            return Ok(None);
        };
        let dir = verified_directory(&self.dir, false)?;
        let data = read_file(
            &dir.path.join(tile_name(entry)),
            Some(entry.bytes),
            codec::MAX_TILE_BYTES,
        )?;
        if digest(&data) != entry.sha256 {
            return Err(invalid("SHA-256 фасадного тайла не совпадает"));
        }
        codec::decode(id, &data).map(Some)
    }

    fn entry(&self, id: ChunkId) -> Option<&TileEntry> {
        let index = self
            .index
            .tiles
            .binary_search_by_key(&id, TileEntry::id)
            .ok()?;
        self.index.tiles.get(index)
    }
}

fn has_map_tile(map: &MapStorage, id: ChunkId) -> bool {
    map.index()
        .tiles
        .binary_search_by_key(&id, TileEntry::id)
        .is_ok()
}

fn layer_dir(root: &Path, map: &MapStorage) -> PathBuf {
    root.join(format!("facades-v{VERSION}-{}", map.index_sha256()))
}

fn index_name(sha256: &str) -> String {
    format!("index-{sha256}.json")
}

fn tile_name(entry: &TileEntry) -> String {
    format!("x{}_z{}-{}.fcd", entry.x, entry.z, entry.sha256)
}
