//! Versioned, immutable storage for generated map tiles and their source report.

use crate::{
    areas::Polygon,
    chunks::ChunkId,
    generate::{CityBuild, ElevationDatum},
    tile_data::{self, Tile},
    triangulate::triangulate,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Version of the cache format and generated map contract.
pub const MAP_STORAGE_VERSION: u16 = 1;
/// Copyright notice required for OpenStreetMap data.
pub const OSM_ATTRIBUTION: &str = "© Участники OpenStreetMap";
/// Source attribution and license information.
pub const OSM_ATTRIBUTION_URL: &str = "https://www.openstreetmap.org/copyright";
/// OpenStreetMap database license identifier.
pub const OSM_LICENSE: &str = "ODbL-1.0";

const INDEX_NAME: &str = "index.json";
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TILE_BYTES: u64 = 256 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Metadata of the verified source snapshot, kept unchanged in the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSource {
    /// Official HTTPS download URL.
    pub url: String,
    /// Lowercase SHA-256 of the original PBF.
    pub sha256: String,
    /// Exact length of the original PBF in bytes.
    pub bytes: u64,
    /// Verified UTC Unix seconds from the PBF replication header.
    pub timestamp: i64,
}

impl MapSource {
    fn validate(&self) -> io::Result<()> {
        let https = self
            .url
            .strip_prefix("https://")
            .is_some_and(|value| !value.is_empty() && !value.starts_with('/'));
        if !https
            || self
                .url
                .contains(|character: char| character.is_whitespace() || character.is_control())
            || !valid_digest(&self.sha256)
            || self.bytes == 0
            || self.timestamp <= 0
        {
            return Err(invalid("Нет точных метаданных исходной выгрузки карты"));
        }
        Ok(())
    }

    fn address(&self) -> String {
        format!("utc{}-{}", self.timestamp, self.sha256)
    }
}

/// One tile's coordinate, byte length and content digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileEntry {
    /// Signed tile column.
    pub x: i32,
    /// Signed tile row.
    pub z: i32,
    /// Exact length of the encoded tile.
    pub bytes: u64,
    /// Lowercase SHA-256 of the encoded tile.
    pub sha256: String,
}

impl TileEntry {
    /// Coordinate expected in the binary tile header.
    pub fn id(&self) -> ChunkId {
        ChunkId {
            x: self.x,
            z: self.z,
        }
    }

    fn file_name(&self) -> String {
        format!("x{}_z{}-{}.tile", self.x, self.z, self.sha256)
    }
}

/// Metrical extent of the final island around the source city.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IslandReport {
    /// Land area in square metres, accounting for any exact holes.
    pub area_m2: f64,
    /// Minimum X/Z of the outer coastline in metres.
    pub min_xz_m: [f64; 2],
    /// Maximum X/Z of the outer coastline in metres.
    pub max_xz_m: [f64; 2],
}

/// Source and generated geometry statistics for this exact cache.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapReport {
    /// Attribution text for the data.
    pub osm_attribution: String,
    /// Public attribution and conditions.
    pub osm_attribution_url: String,
    /// Database license for the source.
    pub osm_license: String,
    /// Area and limits of the final city island.
    pub island: IslandReport,
    /// Number of published binary tiles.
    pub tile_count: usize,
    /// Total length of the binary tile files in bytes.
    pub tile_bytes: u64,
    /// OSM road centreline lengths after the final cut.
    pub road_lengths_m: BTreeMap<String, f64>,
    /// Source buildings with generated geometry.
    pub buildings: usize,
    /// Generated buildings with an estimated total height.
    pub estimated_heights: usize,
    /// Fraction of generated buildings with an estimated height.
    pub estimated_height_fraction: Option<f64>,
    /// Minimum and maximum world Y of LOD0 mesh vertices in metres, if any.
    pub elevation_m: Option<[f64; 2]>,
    /// Exact elevation source and its reference to the urban Ural.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation_source: Option<ElevationDatum>,
    /// Source IDs and messages for incomplete extraction or geometry.
    pub issues: Vec<String>,
}

impl MapReport {
    fn valid_height_fraction(&self) -> bool {
        match (
            height_fraction(self.buildings, self.estimated_heights),
            self.estimated_height_fraction,
        ) {
            (None, None) => true,
            (Some(expected), Some(actual)) => (actual - expected).abs() <= f64::EPSILON,
            _ => false,
        }
    }
}

fn height_fraction(buildings: usize, estimated_heights: usize) -> Option<f64> {
    (buildings != 0).then(|| estimated_heights as f64 / buildings as f64)
}
/// The published JSON index and the cache's statistical report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapIndex {
    /// Version of this cache.
    pub version: u16,
    /// Verified PBF origin and identity.
    pub source: MapSource,
    /// Tiles sorted by signed X, then by signed Z.
    pub tiles: Vec<TileEntry>,
    /// The actual published build statistics.
    pub report: MapReport,
}

impl MapIndex {
    fn validate(&self) -> io::Result<()> {
        if self.version != MAP_STORAGE_VERSION {
            return Err(invalid("Неподдерживаемая версия кеша карты"));
        }
        self.source.validate()?;
        let total = tile_bytes(&self.tiles)?;
        if self
            .tiles
            .windows(2)
            .any(|pair| pair[0].id() >= pair[1].id())
            || self.tiles.iter().any(|tile| {
                tile.bytes == 0 || tile.bytes > MAX_TILE_BYTES || !valid_digest(&tile.sha256)
            })
            || self.report.tile_count != self.tiles.len()
            || self.report.tile_bytes != total
        {
            return Err(invalid("Некорректный перечень тайлов карты"));
        }
        let island = &self.report.island;
        let valid_range = |[min, max]: [f64; 2]| min.is_finite() && max.is_finite() && min <= max;
        if self.report.osm_attribution != OSM_ATTRIBUTION
            || self.report.osm_attribution_url != OSM_ATTRIBUTION_URL
            || self.report.osm_license != OSM_LICENSE
            || self.report.estimated_heights > self.report.buildings
            || !self.report.valid_height_fraction()
            || self
                .report
                .road_lengths_m
                .values()
                .any(|&length| !length.is_finite() || length < 0.0)
            || self
                .report
                .elevation_m
                .is_some_and(|extent| !valid_range(extent))
            || self.report.elevation_source.as_ref().is_some_and(|source| {
                !valid_digest(&source.input_sha256)
                    || !valid_range(source.bounds_m)
                    || !(source.bounds_m[0]..=source.bounds_m[1]).contains(&source.reference_m)
                    || source.samples < 8
                    || source.way_ids.is_empty()
                    || source.way_ids.windows(2).any(|pair| pair[0] >= pair[1])
            })
            || !island.area_m2.is_finite()
            || island.area_m2 <= 0.0
            || !(0..2).all(|axis| {
                valid_range([island.min_xz_m[axis], island.max_xz_m[axis]])
                    && island.min_xz_m[axis] < island.max_xz_m[axis]
            })
        {
            return Err(invalid("Некорректный отчёт карты"));
        }
        Ok(())
    }
}

/// Open map metadata with lazy, verified access to individual tiles.
#[derive(Debug)]
pub struct MapStorage {
    dir: PathBuf,
    index: MapIndex,
    index_sha256: String,
}

impl MapStorage {
    /// Publish tiles and publish the index last. An existing version stays immutable.
    pub fn publish(
        cache_root: impl AsRef<Path>,
        source: MapSource,
        island: &Polygon,
        city: &CityBuild,
    ) -> io::Result<Self> {
        source.validate()?;
        let island = island_report(island)?;
        let mut ordered: Vec<_> = city.tiles.iter().collect();
        ordered.sort_unstable_by_key(|tile| tile.id);
        if ordered.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(invalid("Одна координата тайла присутствует дважды"));
        }

        let dir = verified_directory(&snapshot_dir(cache_root.as_ref(), &source), true)?;
        let mut tiles = Vec::with_capacity(ordered.len());
        for tile in ordered {
            let bytes = tile_data::encode(tile)?;
            let entry = TileEntry {
                x: tile.id.x,
                z: tile.id.z,
                bytes: bytes.len() as u64,
                sha256: digest(&bytes),
            };
            if entry.bytes > MAX_TILE_BYTES {
                return Err(invalid("Тайл карты слишком велик"));
            }
            publish_file(&dir.path, &entry.file_name(), &bytes)?;
            tiles.push(entry);
        }
        let report = MapReport {
            osm_attribution: OSM_ATTRIBUTION.to_owned(),
            osm_attribution_url: OSM_ATTRIBUTION_URL.to_owned(),
            osm_license: OSM_LICENSE.to_owned(),
            island,
            tile_count: tiles.len(),
            tile_bytes: tile_bytes(&tiles)?,
            road_lengths_m: city.road_lengths_m.clone(),
            buildings: city.buildings,
            estimated_heights: city.estimated_heights,
            estimated_height_fraction: height_fraction(city.buildings, city.estimated_heights),
            elevation_m: elevation(&city.tiles),
            elevation_source: city.elevation.clone(),
            issues: city.issues.clone(),
        };
        let index = MapIndex {
            version: MAP_STORAGE_VERSION,
            source,
            tiles,
            report,
        };
        index.validate()?;
        let bytes = serde_json::to_vec_pretty(&index).map_err(io::Error::other)?;
        if bytes.len() as u64 > MAX_INDEX_BYTES {
            return Err(invalid("Индекс карты слишком велик"));
        }

        publish_file(&dir.path, INDEX_NAME, &bytes)?;
        Ok(Self {
            dir: dir.path,
            index,
            index_sha256: digest(&bytes),
        })
    }

    /// Open the index at the address of a known verified source without loading tiles.
    pub fn open(cache_root: impl AsRef<Path>, source: &MapSource) -> io::Result<Self> {
        source.validate()?;
        let result = Self::open_index(snapshot_dir(cache_root.as_ref(), source).join(INDEX_NAME))?;
        if result.index.source != *source {
            return Err(invalid("Метаданные кеша не совпадают с точной выгрузкой"));
        }
        Ok(result)
    }

    /// Open an explicit index in its date and SHA-addressed directory.
    pub fn open_index(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let dir = path
            .parent()
            .ok_or_else(|| invalid("Ожидался путь к индексу карты"))?;
        if path.file_name().is_none_or(|name| name != INDEX_NAME) {
            return Err(invalid("Ожидался файл index.json"));
        }
        let dir = verified_directory(dir, false)?;
        let bytes = read_file(&dir.path.join(INDEX_NAME), None, MAX_INDEX_BYTES)?;
        let index: MapIndex = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        index.validate()?;
        let version = version_dir();
        if dir
            .path
            .file_name()
            .is_none_or(|name| name != index.source.address().as_str())
            || dir
                .path
                .parent()
                .and_then(Path::file_name)
                .is_none_or(|name| name != version.as_str())
        {
            return Err(invalid(
                "Дата, версия или SHA-256 в пути не совпадают с индексом",
            ));
        }
        Ok(Self {
            dir: dir.path,
            index,
            index_sha256: digest(&bytes),
        })
    }

    /// Published source identity, report and ordered tile entries.
    pub fn index(&self) -> &MapIndex {
        &self.index
    }

    /// SHA-256 of the exact index bytes that were written or opened.
    pub fn index_sha256(&self) -> &str {
        &self.index_sha256
    }

    /// Path to this immutable version's published index.
    pub fn index_path(&self) -> PathBuf {
        self.dir.join(INDEX_NAME)
    }

    /// Verify the exact byte length and SHA-256 before decoding a single tile.
    pub fn load_tile(&self, id: ChunkId) -> io::Result<Tile> {
        let index = self
            .index
            .tiles
            .binary_search_by_key(&id, TileEntry::id)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Тайл {id:?} отсутствует в индексе"),
                )
            })?;
        let entry = &self.index.tiles[index];
        let dir = verified_directory(&self.dir, false)?;
        let bytes = read_file(
            &dir.path.join(entry.file_name()),
            Some(entry.bytes),
            MAX_TILE_BYTES,
        )?;
        if digest(&bytes) != entry.sha256 {
            return Err(invalid("SHA-256 тайла карты не совпадает с индексом"));
        }
        let tile = tile_data::decode(&bytes)?;
        if tile.id != id {
            return Err(invalid("Координаты тайла карты не совпадают с индексом"));
        }
        Ok(tile)
    }
}

fn island_report(island: &Polygon) -> io::Result<IslandReport> {
    let fill = triangulate(island)
        .map_err(|error| invalid(&format!("Некорректный контур острова: {error:?}")))?;
    let mut min_xz_m = [f64::INFINITY; 2];
    let mut max_xz_m = [f64::NEG_INFINITY; 2];
    for point in &island.outer {
        let [x, z] = [point.x_m, point.z_m];
        min_xz_m = [min_xz_m[0].min(x), min_xz_m[1].min(z)];
        max_xz_m = [max_xz_m[0].max(x), max_xz_m[1].max(z)];
    }
    Ok(IslandReport {
        area_m2: fill.area_m2,
        min_xz_m,
        max_xz_m,
    })
}

fn elevation(tiles: &[Tile]) -> Option<[f64; 2]> {
    let mut heights = tiles
        .iter()
        .flat_map(|tile| &tile.lods[0])
        .flat_map(|facet| facet.triangle)
        .map(|point| point[1]);
    let first = heights.next()?;
    let extent = heights.fold([first; 2], |[min, max], y| [min.min(y), max.max(y)]);
    Some(extent.map(|y| f64::from(y) / 1000.0))
}

fn tile_bytes(tiles: &[TileEntry]) -> io::Result<u64> {
    tiles.iter().try_fold(0u64, |sum, item| {
        sum.checked_add(item.bytes)
            .ok_or_else(|| invalid("Переполнен размер карты"))
    })
}

fn valid_digest(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn version_dir() -> String {
    format!("v{MAP_STORAGE_VERSION}")
}

fn snapshot_dir(root: &Path, source: &MapSource) -> PathBuf {
    root.join(version_dir()).join(source.address())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn reject_link(metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let linked = metadata.file_type().is_symlink();
    if linked {
        return Err(invalid(
            "Путь кеша карты содержит символическую ссылку или junction",
        ));
    }
    Ok(())
}

struct LockedDirectory {
    path: PathBuf,
    // Windows handles disallow rename for each component during the operation.
    handles: Vec<File>,
}

fn verified_directory(path: &Path, create: bool) -> io::Result<LockedDirectory> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut dir = LockedDirectory {
        path: PathBuf::new(),
        handles: Vec::new(),
    };
    for component in absolute.components() {
        match component {
            Component::Prefix(_) => {
                dir.path.push(component.as_os_str());
                continue;
            }
            Component::RootDir | Component::Normal(_) => dir.path.push(component.as_os_str()),
            Component::CurDir => continue,
            Component::ParentDir => return Err(invalid("В каталоге кеша карты недопустимо '..'")),
        }
        let handle = match directory_component(&dir.path) {
            Ok(handle) => handle,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && create
                    && matches!(component, Component::Normal(_)) =>
            {
                #[cfg(windows)]
                let created = retry_windows_share(|| fs::create_dir(&dir.path));
                #[cfg(not(windows))]
                let created = fs::create_dir(&dir.path);
                match created {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                directory_component(&dir.path)?
            }
            Err(error) => return Err(error),
        };
        dir.handles.extend(handle);
    }
    Ok(dir)
}

fn directory_component(path: &Path) -> io::Result<Option<File>> {
    #[cfg(windows)]
    let (handle, metadata) = {
        let file = no_follow_open(path, true)?;
        let metadata = file.metadata()?;
        (Some(file), metadata)
    };
    #[cfg(not(windows))]
    let (handle, metadata) = (None, fs::symlink_metadata(path)?);

    reject_link(&metadata)?;
    if !metadata.is_dir() {
        return Err(invalid("Ожидался обычный каталог кеша карты"));
    }
    Ok(handle)
}

// A no-replace rename can expose the winning name just before Windows releases
// the publisher's handle. Do not relax sharing or turn an I/O failure into a
// match. Retry only the individual operation, never the whole publication.
#[cfg(windows)]
fn retry_windows_share<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    for delay_ms in [1, 2, 4, 8, 16, 32, 64] {
        match operation() {
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            other => return other,
        }
    }
    operation()
}

#[cfg(windows)]
fn no_follow_open(path: &Path, directory: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let flags = FILE_FLAG_OPEN_REPARSE_POINT
        | if directory {
            FILE_FLAG_BACKUP_SEMANTICS
        } else {
            0
        };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | if directory { FILE_SHARE_WRITE } else { 0 })
        .custom_flags(flags);
    retry_windows_share(|| options.open(path))
}

fn regular_file(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    let (file, metadata) = {
        let file = no_follow_open(path, false)?;
        let metadata = file.metadata()?;
        (file, metadata)
    };
    #[cfg(not(windows))]
    let metadata = fs::symlink_metadata(path)?;

    reject_link(&metadata)?;
    if !metadata.is_file() {
        return Err(invalid("Ожидался обычный файл кеша карты"));
    }
    #[cfg(not(windows))]
    let file = File::open(path)?;
    Ok(file)
}
fn read_file(path: &Path, expected: Option<u64>, limit: u64) -> io::Result<Vec<u8>> {
    let file = regular_file(path)?;
    let size = file.metadata()?.len();
    if size > limit || expected.is_some_and(|exact| exact != size) {
        return Err(invalid("Размер файла кеша карты не совпадает с допустимым"));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(size as usize)
        .map_err(io::Error::other)?;
    file.take(size + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err(invalid("Размер файла кеша карты изменился при чтении"));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn windows_publication_paths(
    staged: &Path,
    target: &Path,
) -> io::Result<(LockedDirectory, PathBuf, PathBuf)> {
    // Both names use the same verified parent. Keep the no-rename handles
    // alive while resolving its extended Windows path and during publication.
    // Canonicalizing the destination itself would require it to already exist.
    let parent = staged
        .parent()
        .ok_or_else(|| invalid("Нет каталога временного файла"))?;
    let guard = verified_directory(parent, false)?;
    let folder = retry_windows_share(|| guard.path.canonicalize())?;
    let file = |path: &Path| {
        path.file_name()
            .map(|name| folder.join(name))
            .ok_or_else(|| invalid("Нет имени публикуемого файла карты"))
    };
    Ok((guard, file(staged)?, file(target)?))
}

/// Publish one closed, fully synced file without replacing an earlier publication.
/// On a conflict, the staging file is left intact for comparison and caller cleanup.
pub fn publish_staged_file(staged: &Path, target: &Path) -> io::Result<()> {
    if staged.parent() != target.parent() || staged == target {
        return Err(invalid(
            "Для публикации нужны два разных имени в одном каталоге",
        ));
    }
    #[cfg(windows)]
    {
        // tempfile calls MoveFileExW directly. Unlike std::fs it does not
        // expand long paths on our behalf. Never follow the staged name.
        let (_guard, staged, target) = windows_publication_paths(staged, target)?;
        retry_windows_share(|| {
            let metadata = fs::symlink_metadata(&staged)?;
            reject_link(&metadata)?;
            if !metadata.is_file() {
                return Err(invalid("Временный файл карты должен быть обычным файлом"));
            }
            let mut path = tempfile::TempPath::try_from_path(&staged)?;
            path.disable_cleanup(true);
            path.persist_noclobber(&target).map_err(|e| e.error)
        })
    }
    #[cfg(not(windows))]
    fs::hard_link(staged, target)
}

fn publish_file(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let target = dir.join(name);
    match compare_published(&target, bytes) {
        Ok(true) => return Ok(()),
        Ok(false) => return Err(conflict(&target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let (temporary, mut file) = Temporary::create(dir)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    match publish_staged_file(&temporary.0, &target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if compare_published(&target, bytes)? {
                Ok(())
            } else {
                Err(conflict(&target))
            }
        }
        Err(error) => Err(error),
    }
}

fn compare_published(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let mut file = regular_file(path)?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0; 16 * 1024];
    for chunk in bytes.chunks(buffer.len()) {
        let actual = &mut buffer[..chunk.len()];
        file.read_exact(actual)?;
        if actual != chunk {
            return Ok(false);
        }
    }
    Ok(file.read(&mut buffer[..1])? == 0)
}

fn conflict(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "Опубликованный файл кеша имеет иное содержимое: {}",
            path.display()
        ),
    )
}

struct Temporary(PathBuf);

impl Temporary {
    fn create(dir: &Path) -> io::Result<(Self, File)> {
        loop {
            let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".map-{}-{id}.tmp", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub mod facades;

/// Read and publish an optional verified render-only ground mask layer.
pub mod ground_cover;
