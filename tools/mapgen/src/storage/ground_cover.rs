//! Independently pinned grass coverage beside a published geometry index.

use super::{
    MapStorage, digest, invalid, publish_file, read_file, valid_digest, verified_directory,
};
use crate::{
    chunks::ChunkId,
    generate::ground_cover::{GroundCover, MASK_EDGE, Mask},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

const VERSION: u16 = 1;
const MASK_BYTES: u64 = (MASK_EDGE * MASK_EDGE) as u64;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_BINDING_BYTES: u64 = 2 * 1024;
const DIRECTORY: &str = "data/map-ground-cover";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u16,
    map_index_sha256: String,
    cover_index_sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u16,
    map_index_sha256: String,
    source_sha256: String,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    x: i32,
    z: i32,
    mask: EncodedMask,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum EncodedMask {
    Soil,
    Grass,
    Mixed { sha256: String },
}

impl Row {
    fn id(&self) -> ChunkId {
        ChunkId {
            x: self.x,
            z: self.z,
        }
    }
}

impl Index {
    fn validate(&self, map: &MapStorage) -> io::Result<()> {
        if self.version != VERSION
            || self.map_index_sha256 != map.index_sha256()
            || self.source_sha256 != map.index().source.sha256
        {
            return Err(invalid(
                "Покрытие грунта относится к другой карте или выгрузке",
            ));
        }
        let tiles = &map.index().tiles;
        if self.rows.len() != tiles.len()
            || self.rows.iter().zip(tiles).any(|(row, tile)| {
                row.id() != tile.id()
                    || matches!(&row.mask, EncodedMask::Mixed { sha256 } if !valid_digest(sha256))
            })
        {
            return Err(invalid(
                "Индекс покрытия грунта не совпадает с каталогом карты",
            ));
        }
        Ok(())
    }
}

/// One authenticated archive input, relative to the project root.
pub struct GroundCoverFile {
    /// Project-relative path of this binding, index or mask.
    pub relative_path: PathBuf,
    /// Exact number of bytes covered by the digest.
    pub bytes: u64,
    /// Lowercase SHA-256 of the original authenticated bytes.
    pub sha256: String,
}

/// A client-only layer lookup tied to the complete catalogue of an exact map.
#[derive(Debug)]
pub struct GroundCoverStorage {
    directory: PathBuf,
    index: Index,
    index_sha256: String,
    index_bytes: u64,
}

impl GroundCoverStorage {
    /// Build a fully indexed layer and publish its exact index after immutable masks.
    ///
    /// The caller must identify the SHA-256 of the verified PBF used to build cover.
    pub fn publish_generated(
        maps: &Path,
        map: &MapStorage,
        source_sha256: &str,
        cover: &GroundCover,
    ) -> io::Result<Self> {
        let masks = map.index().tiles.iter().map(|tile| cover.sample(tile.id()));
        Self::publish(maps, map, source_sha256, masks)
    }

    fn publish(
        maps: &Path,
        map: &MapStorage,
        source_sha256: &str,
        masks: impl IntoIterator<Item = Mask>,
    ) -> io::Result<Self> {
        if source_sha256 != map.index().source.sha256 || !valid_digest(source_sha256) {
            return Err(invalid(
                "Хеш исходной выгрузки покрытия не совпадает с картой",
            ));
        }
        let mut index = Index {
            version: VERSION,
            map_index_sha256: map.index_sha256().to_owned(),
            source_sha256: source_sha256.to_owned(),
            rows: Vec::with_capacity(map.index().tiles.len()),
        };
        let directory = verified_directory(&layer_path(maps, map), true)?;
        let mut masks = masks.into_iter();
        let mut edges = BTreeMap::new();
        for tile in &map.index().tiles {
            let mask = masks
                .next()
                .ok_or_else(|| invalid("Отсутствует покрытие для тайла карты"))?;
            let id = tile.id();
            let stored = match &mask {
                Mask::Uniform(0) => EncodedMask::Soil,
                Mask::Uniform(255) => EncodedMask::Grass,
                Mask::Mixed(weights) if weights.len() as u64 == MASK_BYTES => EncodedMask::Mixed {
                    sha256: digest(weights),
                },
                _ => return Err(invalid("Некорректные отсчёты покрытия грунта")),
            };
            verify_edges(&mut edges, id, &mask)?;
            if let (Mask::Mixed(weights), EncodedMask::Mixed { sha256 }) = (mask, &stored) {
                publish_file(&directory.path, &mask_name(sha256), &weights)?;
            }
            index.rows.push(Row {
                x: id.x,
                z: id.z,
                mask: stored,
            });
        }
        if masks.next().is_some() {
            return Err(invalid("Лишняя маска покрытия грунта"));
        }
        index.validate(map)?;
        let bytes = serde_json::to_vec(&index).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_INDEX_BYTES {
            return Err(invalid("Индекс покрытия грунта слишком велик"));
        }
        let index_sha256 = digest(&bytes);
        publish_file(&directory.path, &index_name(&index_sha256), &bytes)?;
        Ok(Self {
            directory: directory.path,
            index,
            index_sha256,
            index_bytes: bytes.len() as u64,
        })
    }

    /// The exact index SHA required for subsequent reads.
    pub fn index_sha256(&self) -> &str {
        &self.index_sha256
    }

    /// The number of tiles with an authenticated ground cover decision.
    pub fn tile_count(&self) -> usize {
        self.index.rows.len()
    }

    /// The immutable index path for handoff and packaging.
    pub fn index_path(&self) -> PathBuf {
        self.directory.join(index_name(&self.index_sha256))
    }

    /// The only optional binding path that can enable this layer in a project.
    pub fn relative_binding_path(map: &MapStorage) -> PathBuf {
        Path::new(DIRECTORY).join(binding_name(map))
    }

    /// Serialize the exact candidate binding without changing any active selector.
    pub fn binding_bytes(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec_pretty(&Binding {
            version: VERSION,
            map_index_sha256: self.index.map_index_sha256.clone(),
            cover_index_sha256: self.index_sha256.clone(),
        })
        .map_err(io::Error::other)
    }

    /// Resolve only this map's optional binding and open the specified layer.
    ///
    /// A missing binding is the legacy path. An invalid or broken binding is an
    /// error, including when its layer index is missing. Referenced tile errors
    /// are checked when that tile is requested.
    pub fn open_for_map(root: &Path, map: &MapStorage) -> io::Result<Option<Self>> {
        Ok(Self::open_bound(root, map)?.map(|(layer, _)| layer))
    }

    /// Authenticate the selected binding, index and each distinct mixed mask needed in an archive.
    /// An unbound map has no ground cover files, even if other bindings exist beside its profile.
    pub fn verified_package_files(
        root: &Path,
        map: &MapStorage,
    ) -> io::Result<Vec<GroundCoverFile>> {
        let Some((layer, binding)) = Self::open_bound(root, map)? else {
            return Ok(Vec::new());
        };
        let relative = layer_path(Path::new("assets/maps"), map);
        let directory = verified_directory(&layer.directory, false)?;
        let masks: BTreeSet<_> = layer
            .index
            .rows
            .iter()
            .filter_map(|row| match &row.mask {
                EncodedMask::Mixed { sha256 } => Some(sha256.as_str()),
                EncodedMask::Soil | EncodedMask::Grass => None,
            })
            .collect();
        let mut files = Vec::with_capacity(masks.len() + 2);
        files.push(GroundCoverFile {
            relative_path: Self::relative_binding_path(map),
            bytes: binding.len() as u64,
            sha256: digest(&binding),
        });
        files.push(GroundCoverFile {
            relative_path: relative.join(index_name(&layer.index_sha256)),
            bytes: layer.index_bytes,
            sha256: layer.index_sha256,
        });
        for sha256 in masks {
            read_mask(&directory.path, sha256)?;
            files.push(GroundCoverFile {
                relative_path: relative.join(mask_name(sha256)),
                bytes: MASK_BYTES,
                sha256: sha256.to_owned(),
            });
        }
        Ok(files)
    }

    fn open_bound(root: &Path, map: &MapStorage) -> io::Result<Option<(Self, Vec<u8>)>> {
        let read_binding = || {
            let directory = verified_directory(&root.join(DIRECTORY), false)?;
            read_file(
                &directory.path.join(binding_name(map)),
                None,
                MAX_BINDING_BYTES,
            )
        };
        let bytes = match read_binding() {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let binding: Binding = parse_json(&bytes)?;
        if binding.version != VERSION || binding.map_index_sha256 != map.index_sha256() {
            return Err(invalid("Привязка покрытия грунта относится к другой карте"));
        }
        let layer = Self::open(&root.join("assets/maps"), map, &binding.cover_index_sha256)?;
        Ok(Some((layer, bytes)))
    }

    /// Open an exact layer by SHA. This never searches neighbouring map directories.
    pub fn open(maps: &Path, map: &MapStorage, expected: &str) -> io::Result<Self> {
        if !valid_digest(expected) {
            return Err(invalid("Ожидался точный SHA-256 индекса покрытия грунта"));
        }
        let directory = verified_directory(&layer_path(maps, map), false)?;
        let bytes = read_file(
            &directory.path.join(index_name(expected)),
            None,
            MAX_INDEX_BYTES,
        )?;
        if digest(&bytes) != expected {
            return Err(invalid("SHA-256 индекса покрытия грунта не совпадает"));
        }
        let index: Index = parse_json(&bytes)?;
        index.validate(map)?;
        Ok(Self {
            directory: directory.path,
            index,
            index_sha256: expected.to_owned(),
            index_bytes: bytes.len() as u64,
        })
    }

    /// Authenticate only the requested tile. An unknown world tile has no mask.
    pub fn load_tile(&self, id: ChunkId) -> io::Result<Option<Mask>> {
        let Ok(row) = self.index.rows.binary_search_by_key(&id, Row::id) else {
            return Ok(None);
        };
        let mask = match &self.index.rows[row].mask {
            EncodedMask::Soil => Mask::Uniform(0),
            EncodedMask::Grass => Mask::Uniform(255),
            EncodedMask::Mixed { sha256 } => {
                let directory = verified_directory(&self.directory, false)?;
                Mask::Mixed(read_mask(&directory.path, sha256)?.into_boxed_slice())
            }
        };
        Ok(Some(mask))
    }
}

fn read_mask(directory: &Path, sha256: &str) -> io::Result<Vec<u8>> {
    let bytes = read_file(
        &directory.join(mask_name(sha256)),
        Some(MASK_BYTES),
        MASK_BYTES,
    )?;
    if digest(&bytes) != sha256 {
        return Err(invalid("SHA-256 маски грунта не совпадает"));
    }
    Ok(bytes)
}

fn parse_json<T: serde::de::DeserializeOwned>(data: &[u8]) -> io::Result<T> {
    serde_json::from_slice(data).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn layer_path(maps: &Path, map: &MapStorage) -> PathBuf {
    maps.join(format!("ground-cover-v{VERSION}-{}", map.index_sha256()))
}

fn index_name(sha256: &str) -> String {
    format!("index-{sha256}.json")
}

fn mask_name(sha256: &str) -> String {
    format!("mask-{sha256}.r8")
}

fn binding_name(map: &MapStorage) -> String {
    format!("{}.json", map.index_sha256())
}

// Compare the exact pair of edge samples needed for bilinear filtering.
// West and east scan increasing Z, north and south scan increasing X.
fn edge_hashes(mask: &Mask) -> [String; 4] {
    const END: usize = MASK_EDGE - 2;
    let texels = match mask {
        Mask::Mixed(texels) => texels,
        Mask::Uniform(value) => {
            let edge = digest(&[*value; 2 * MASK_EDGE]);
            return std::array::from_fn(|_| edge.clone());
        }
    };
    let mut edges = [[0; 2 * MASK_EDGE]; 4];
    for i in 0..MASK_EDGE {
        for adjacent in 0..2 {
            let sample = i * 2 + adjacent;
            let at = |x, z| texels[z * MASK_EDGE + x];
            edges[0][sample] = at(adjacent, i);
            edges[1][sample] = at(END + adjacent, i);
            edges[2][sample] = at(i, adjacent);
            edges[3][sample] = at(i, END + adjacent);
        }
    }
    edges.map(|edge| digest(&edge))
}

fn verify_edges(
    accepted: &mut BTreeMap<ChunkId, [String; 4]>,
    id: ChunkId,
    mask: &Mask,
) -> io::Result<()> {
    let edges = edge_hashes(mask);
    let west = id.x.checked_sub(1).map(|x| ChunkId { x, z: id.z });
    let north = id.z.checked_sub(1).map(|z| ChunkId { x: id.x, z });
    for (neighbor, side, opposite) in [(west, 0, 1), (north, 2, 3)] {
        if let Some(previous) = neighbor.and_then(|key| accepted.get(&key))
            && edges[side] != previous[opposite]
        {
            return Err(invalid(&format!(
                "Краевые отсчёты покрытия грунта расходятся у {id:?}"
            )));
        }
    }
    accepted.insert(id, edges);
    Ok(())
}
