//! Supplemental OSM residential windows for the tile worker. A candidate has
//! no rendering authority until both triangles in the live Near tile match.
use super::panels::{self, PanelMesh};
use oren_mapgen::{
    chunks::{ChunkId, PointMm},
    facade_geometry::{FullWall, WallSide, windows_and_entries},
    facade_source::{FacadeKey, OsmBuildingId},
    material::MapMaterial,
    storage::{
        MapStorage,
        facades::{FacadeStorage, FacadeTile},
    },
    tile_data::{Facet, Tile},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::Path,
};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EXTRA_WINDOWS: usize = 1536;
type Ends = [[i32; 2]; 2];
type Wall = (i64, Ends, u8);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    version: u16,
    source_sha256: String,
    walls: Vec<Wall>,
}

#[derive(Default)]
pub(in crate::map_view) struct Catalogue(BTreeMap<ChunkId, Vec<Wall>>);

impl Catalogue {
    pub(in crate::map_view) fn load(
        root: Option<&Path>,
        map: Option<&MapStorage>,
        facades: Option<&FacadeStorage>,
    ) -> Self {
        let (Some(root), Some(map), Some(facades)) = (root, map, facades) else {
            return Self::default();
        };
        if !facades.is_for_map(map) {
            return Self::default();
        }
        match Self::read(root, &map.index().source.sha256) {
            Ok(layer) => layer,
            Err(error) => {
                tracing::warn!(%error,"Дополнительный слой жилых окон отклонён");
                Self::default()
            }
        }
    }

    fn read(root: &Path, source: &str) -> io::Result<Self> {
        let path = root.join("data/residential-windows.ron");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let resolved = path.canonicalize()?;
        if !resolved.starts_with(root.canonicalize()?) || !resolved.is_file() {
            return Err(io::Error::other("Недопустимый путь к списку стен"));
        }
        let mut bytes = Vec::new();
        File::open(resolved)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("Слишком большой список жилых стен"));
        }
        let layer: Layer = ron::de::from_bytes(&bytes).map_err(io::Error::other)?;
        let result = Self::index(layer, source)?;
        tracing::info!(
            tiles = result.0.len(),
            "Подключены дополнительные жилые фасады"
        );
        Ok(result)
    }

    fn index(layer: Layer, source: &str) -> io::Result<Self> {
        if layer.version != 1
            || layer.source_sha256 != source
            || layer.walls.len() > 250_000
            || layer.walls.is_empty()
            || layer.walls.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(io::Error::other(
                "Источник или порядок жилых стен не совпадает",
            ));
        }
        let mut result = Self::default();
        for row @ (way, ends, levels) in layer.walls {
            let [a, b] = ends.map(|[x, z]| ChunkId::containing(PointMm { x, z }));
            let [[x, z], [u, v]] = ends;
            let mm = (f64::from(x) - f64::from(u)).hypot(f64::from(z) - f64::from(v));
            if a != b
                || way <= 0
                || matches!(way, 44_555_940 | 44_555_810)
                || !(1..=7).contains(&levels)
                || !(7500.0..=110_000.0).contains(&mm)
                || (levels > 2 && mm < 13_000.0)
            {
                return Err(io::Error::other("Некорректный контур жилой стены"));
            }
            result.0.entry(a).or_default().push(row);
        }
        Ok(result)
    }

    pub(super) fn append(&self, base: &Tile, original: &FacadeTile, groups: &mut [PanelMesh; 2]) {
        let Some(rows) = self.0.get(&base.id) else {
            return;
        };
        if original.id != base.id || rows.len() > 4096 {
            return;
        }
        let extra = features(rows, base, original);
        if extra.is_empty() {
            return;
        }
        // Keep all original panels even if supplemental data are malformed.
        match FacadeTile::clip(base.id, &extra).and_then(|tile| panels::prepare(&tile)) {
            Ok(additions) => {
                for (mesh, extra) in groups.iter_mut().zip(additions) {
                    mesh.positions.extend(extra.positions);
                    mesh.normals.extend(extra.normals);
                    mesh.uv.extend(extra.uv);
                }
            }
            Err(error) => {
                tracing::warn!(id=?base.id,%error,"Дополнительные окна не прошли проверку")
            }
        }
    }
}

fn canonical(mut ends: Ends) -> Ends {
    ends.sort_unstable();
    ends
}

/// The original winding, diagonal, shared corners, material and exact bottom
/// and top must all be present. Reject clipped, sloped and incomplete walls.
fn wall(pair: &[Facet], id: ChunkId) -> Option<(Ends, [i32; 2])> {
    let [first, second] = pair else { return None };
    if first.material != MapMaterial::BuildingWall as u16 || second.material != first.material {
        return None;
    }
    let [[ax, low, az], [x, high, z], [bx, top, bz]] = first.triangle;
    if ax != x
        || az != z
        || high != top
        || high <= low
        || second.triangle != [[ax, low, az], [bx, high, bz], [bx, low, bz]]
    {
        return None;
    }
    let [ox, oz] = id.origin_mm();
    let global = |x: i32, z: i32| -> Option<[i32; 2]> {
        Some([
            i32::try_from(ox + i64::from(x)).ok()?,
            i32::try_from(oz + i64::from(z)).ok()?,
        ])
    };
    Some(([global(ax, az)?, global(bx, bz)?], [low, high]))
}

fn features(
    rows: &[Wall],
    base: &Tile,
    original: &FacadeTile,
) -> Vec<oren_mapgen::facade_geometry::Feature> {
    let mut occupied = BTreeSet::new();
    let mut known = BTreeSet::new();
    for record in &original.records {
        occupied.insert(canonical(record.key.wall));
        known.insert(record.key.owner.source);
    }
    let mut observed = BTreeMap::new();
    for pair in base.lods[0].windows(2) {
        if let Some((ends, height)) = wall(pair, base.id) {
            observed
                .entry(ends)
                .and_modify(|previous| *previous = None)
                .or_insert(Some(height));
        }
    }
    let mut output = Vec::new();
    for &(way, ends, levels) in rows {
        let Some(Some([bottom, top])) = observed.get(&ends).copied() else {
            continue;
        };
        let source = OsmBuildingId::Way(way);
        let rise = (i64::from(top) - i64::from(bottom)) / i64::from(levels);
        if known.contains(&source)
            || occupied.contains(&canonical(ends))
            || !(2600..=4800).contains(&rise)
        {
            continue;
        }
        let owner = FacadeKey { source, polygon: 0 };
        let plane = FullWall {
            ring: 0,
            original_xz_mm: ends,
            wall_y_mm: [bottom, top],
            outward: WallSide::Right,
        };
        let Ok(windows) = windows_and_entries(owner, plane, levels, &[]) else {
            continue;
        };
        if output.len() + windows.len() > MAX_EXTRA_WINDOWS {
            continue;
        }
        occupied.insert(canonical(ends));
        output.extend(windows);
    }
    output
}
