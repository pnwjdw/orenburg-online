use super::{FacadeStorage, FacadeTile, MapStorage, invalid};
use crate::{
    chunks::{CHUNK_MM, ChunkId, PointMm},
    facade_geometry::windows_for_source,
    facade_source::{FacadeSource, FacadeSources},
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::{collections::BTreeSet, io, path::Path};

const MAX_BUILDING_POLYGONS: usize = 262_144;
pub(super) const MAX_CANDIDATES_PER_TILE: usize = 4_096;
type SourceEntry<'a> = GeomWithData<Rectangle<[f64; 2]>, &'a FacadeSource>;

impl FacadeStorage {
    /// Build and publish an on-demand facade layer from the same generation as the base map.
    ///
    /// The caller supplies source polygons from the base map generation. Only matching sorted,
    /// existing map tile IDs can receive panels. Each record uses the ordinary facade clipper.
    pub fn publish_generated(
        root: impl AsRef<Path>,
        map: &MapStorage,
        sources: &FacadeSources,
    ) -> io::Result<Self> {
        let spatial = spatial_index(sources)?;
        let tiles =
            map.index()
                .tiles
                .iter()
                .filter_map(|entry| match build_tile(&spatial, entry.id()) {
                    Ok(tile) if tile.records.is_empty() => None,
                    result => Some(result),
                });
        Self::publish(root, map, tiles)
    }
}

fn allowed_sources(count: usize, omitted: usize) -> io::Result<()> {
    if omitted != 0 || count > MAX_BUILDING_POLYGONS {
        return Err(invalid(
            "Неполный или слишком большой набор контуров фасадов",
        ));
    }
    Ok(())
}

fn spatial_index(sources: &FacadeSources) -> io::Result<RTree<SourceEntry<'_>>> {
    allowed_sources(sources.buildings.len(), sources.omitted)?;
    let mut keys = BTreeSet::new();
    let entries = sources
        .buildings
        .iter()
        .map(|source| {
            if !keys.insert(source.key) {
                return Err(invalid("Повторный исходный контур фасада"));
            }
            let bounds = quantized_bounds(source)
                .ok_or_else(|| invalid("Некорректный контур или высота фундамента фасада"))?;
            Ok(GeomWithData::new(Rectangle::from_aabb(bounds), source))
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(RTree::bulk_load(entries))
}

fn quantized_bounds(source: &FacadeSource) -> Option<AABB<[f64; 2]>> {
    let ring = &source.footprint.outer;
    if !source.foundation_y_m.is_finite()
        || source.wall_y_mm[0] >= source.wall_y_mm[1]
        || ring.len() < 4
        || ring.first() != ring.last()
    {
        return None;
    }
    let (mut low, mut high) = ([i32::MAX; 2], [i32::MIN; 2]);
    for &point in ring {
        let point = PointMm::from_projection(point)?;
        low = [low[0].min(point.x), low[1].min(point.z)];
        high = [high[0].max(point.x), high[1].max(point.z)];
    }
    Some(AABB::from_corners(low.map(f64::from), high.map(f64::from)))
}

fn build_tile(spatial: &RTree<SourceEntry<'_>>, id: ChunkId) -> io::Result<FacadeTile> {
    let low = id.origin_mm();
    let area = AABB::from_corners(
        low.map(|axis| axis as f64),
        low.map(|axis| (axis + CHUNK_MM) as f64),
    );
    let mut candidates = spatial
        .locate_in_envelope_intersecting(area)
        .map(|entry| entry.data)
        .take(MAX_CANDIDATES_PER_TILE + 1)
        .collect::<Vec<_>>();
    if candidates.len() > MAX_CANDIDATES_PER_TILE {
        return Err(invalid("Слишком много исходных фасадов для одного тайла"));
    }
    candidates.sort_unstable_by_key(|source| source.key);
    let mut tile = FacadeTile {
        id,
        records: Vec::new(),
    };
    for source in candidates {
        for feature in windows_for_source(source).map_err(|error| {
            invalid(&format!("Фасад {:?} в тайле {id:?}: {error:?}", source.key))
        })? {
            tile.push_clipped(&feature)?;
        }
    }
    tile.finish()
}
