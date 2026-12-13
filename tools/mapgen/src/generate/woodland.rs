//! Add broadleaf canopy inside the verified woodland relation at map build time.

use super::{invalid, point_mm};
use crate::{
    areas::Polygon,
    chunks::{ChunkId, PointMm},
    extract::CityExtract,
    material::MapMaterial,
    projection::HorizontalPoint,
    tile_builder::Tiles,
    tile_data::{
        Placement, TREE_OSM, TREE_WOODLAND, Tile, ZAAURALNAYA_GROVE_OSM_RELATION, dry_tree_support,
    },
    tile_mesh::WorldVertex,
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::{collections::BTreeMap, io};

const STEP_MM: i64 = 22_000;
const JITTER_MM: i64 = 7_000;
const CANOPY_MM: i32 = 3_600;
const AUTHORED_MM: i32 = 7_200;
const MAX_CELLS: i64 = 32_768;

pub(super) fn place(city: &CityExtract, tiles: &mut Tiles) -> io::Result<()> {
    let Some(area) = city.areas.get(&ZAAURALNAYA_GROVE_OSM_RELATION) else {
        return Ok(());
    };
    if !area
        .tags
        .iter()
        .any(|(key, value)| key == "natural" && value == "wood")
    {
        return Ok(());
    }

    let mut candidates = BTreeMap::new();
    for polygon in &area.polygons {
        let Some(([min_x, min_z], [max_x, max_z])) = cells(polygon)? else {
            continue;
        };
        for cell_x in min_x..=max_x {
            for cell_z in min_z..=max_z {
                if let Some(point) = candidate(cell_x, cell_z)
                    && within_woodland(polygon, point)
                {
                    candidates.insert([cell_x, cell_z], point);
                }
            }
        }
    }

    let mut obstruction_cache = BTreeMap::new();
    let mut planting = Vec::new();
    for point in candidates.into_values() {
        if let Some(height) = safe_height(tiles, &mut obstruction_cache, point) {
            planting.push(Placement {
                osm_id: ZAAURALNAYA_GROVE_OSM_RELATION,
                kind: TREE_WOODLAND,
                point: [point.x, height, point.z],
            });
        }
    }
    for tree in planting {
        tiles.object(tree)?;
    }
    Ok(())
}

type CellBounds = ([i64; 2], [i64; 2]);

fn cells(polygon: &Polygon) -> io::Result<Option<CellBounds>> {
    let Some(&first) = polygon.outer.first() else {
        return Ok(None);
    };
    let cell = |point| {
        point_mm(point)
            .map(|point| [point.x, point.z].map(|axis| i64::from(axis).div_euclid(STEP_MM)))
    };
    let first = cell(first)?;
    let (mut low, mut high) = (first, first);
    for &point in &polygon.outer[1..] {
        let [x, z] = cell(point)?;
        low[0] = low[0].min(x);
        low[1] = low[1].min(z);
        high[0] = high[0].max(x);
        high[1] = high[1].max(z);
    }
    let count = (high[0] - low[0] + 1) * (high[1] - low[1] + 1);
    if count > MAX_CELLS {
        return Err(invalid(
            "Зауральная роща вышла за пределы окна расстановки деревьев",
        ));
    }
    Ok(Some((low, high)))
}

fn candidate(cell_x: i64, cell_z: i64) -> Option<PointMm> {
    let hash = (cell_x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (cell_z as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    let hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    let hash = hash ^ (hash >> 31);
    if hash >> 56 < 48 {
        return None;
    }
    let axis = |cell: i64, random: u64| {
        let jitter = (random & 0xffff) as i64 % (JITTER_MM * 2 + 1) - JITTER_MM;
        i32::try_from(cell * STEP_MM + STEP_MM / 2 + jitter).ok()
    };
    Some(PointMm {
        x: axis(cell_x, hash)?,
        z: axis(cell_z, hash >> 16)?,
    })
}

fn within_woodland(polygon: &Polygon, point: PointMm) -> bool {
    let [x_m, z_m] = [point.x, point.z].map(|axis| f64::from(axis) * 0.001);
    let horizontal = |point: HorizontalPoint| [point.x_m, point.z_m];
    let margin_sq = (f64::from(CANOPY_MM) * 0.001).powi(2);
    polygon.contains(HorizontalPoint { x_m, z_m })
        && std::iter::once(&polygon.outer)
            .chain(&polygon.holes)
            .all(|ring| {
                ring.windows(2).all(|edge| {
                    distance_sq([x_m, z_m], horizontal(edge[0]), horizontal(edge[1])) > margin_sq
                })
            })
}

// Check the true canopy envelope against clipped source geometry, including
// paved crossings and shore lines whose vertices are in the adjacent tile.
type Surface = GeomWithData<Rectangle<[i64; 2]>, [WorldVertex; 3]>;

struct Obstructions {
    surfaces: RTree<Surface>,
    authored: Vec<[i32; 2]>,
}

impl Obstructions {
    fn new(tile: &Tile) -> Self {
        let surfaces = tile.lods[0]
            .iter()
            .filter(|facet| {
                matches!(
                    MapMaterial::try_from(facet.material),
                    Ok(MapMaterial::Road
                        | MapMaterial::Sidewalk
                        | MapMaterial::Rail
                        | MapMaterial::Water
                        | MapMaterial::BuildingWall
                        | MapMaterial::BuildingRoof)
                )
            })
            .map(|facet| {
                let [a, b, c] = facet.triangle.map(|[x, _, z]| [i64::from(x), i64::from(z)]);
                let low = [a[0].min(b[0]).min(c[0]), a[1].min(b[1]).min(c[1])];
                let high = [a[0].max(b[0]).max(c[0]), a[1].max(b[1]).max(c[1])];
                GeomWithData::new(Rectangle::from_corners(low, high), facet.triangle)
            })
            .collect();
        let authored = tile
            .objects
            .iter()
            .filter(|object| object.kind == TREE_OSM && object.osm_id > 0)
            .map(|object| [object.point[0], object.point[2]])
            .collect();
        Self {
            surfaces: RTree::bulk_load(surfaces),
            authored,
        }
    }

    fn blocks(&self, [x, z]: [i32; 2]) -> bool {
        let limit = f64::from(CANOPY_MM).powi(2);
        let envelope = AABB::from_corners(
            [i64::from(x - CANOPY_MM), i64::from(z - CANOPY_MM)],
            [i64::from(x + CANOPY_MM), i64::from(z + CANOPY_MM)],
        );
        let point = [x, z].map(f64::from);
        self.surfaces
            .locate_in_envelope_intersecting(envelope)
            .any(|surface| triangle_distance_sq(point, surface.data) <= limit)
            || self.authored.iter().any(|&tree| {
                let tree = tree.map(f64::from);
                norm_sq([point[0] - tree[0], point[1] - tree[1]]) <= f64::from(AUTHORED_MM).powi(2)
            })
    }
}

fn safe_height(
    tiles: &Tiles,
    cache: &mut BTreeMap<ChunkId, Obstructions>,
    point: PointMm,
) -> Option<i32> {
    let current = ChunkId::containing(point);
    let local = |tile: ChunkId| {
        let [x, z] = tile.origin_mm();
        [
            (i64::from(point.x) - x) as i32,
            (i64::from(point.z) - z) as i32,
        ]
    };
    let min = ChunkId::containing(PointMm {
        x: point.x.checked_sub(AUTHORED_MM)?,
        z: point.z.checked_sub(AUTHORED_MM)?,
    });
    let max = ChunkId::containing(PointMm {
        x: point.x.checked_add(AUTHORED_MM)?,
        z: point.z.checked_add(AUTHORED_MM)?,
    });
    for x in min.x..=max.x {
        for z in min.z..=max.z {
            let id = ChunkId { x, z };
            if let Some(tile) = tiles.existing(id)
                && cache
                    .entry(id)
                    .or_insert_with(|| Obstructions::new(tile))
                    .blocks(local(id))
            {
                return None;
            }
        }
    }
    dry_tree_support(tiles.existing(current)?, local(current))
}

fn triangle_distance_sq(point: [f64; 2], triangle: [WorldVertex; 3]) -> f64 {
    let [a, b, c] = triangle.map(|[x, _, z]| [f64::from(x), f64::from(z)]);
    let cross = |u: [f64; 2], v: [f64; 2], p: [f64; 2]| {
        (v[0] - u[0]) * (p[1] - u[1]) - (v[1] - u[1]) * (p[0] - u[0])
    };
    let edges = [(a, b), (b, c), (c, a)];
    let sides = edges.map(|(u, v)| cross(u, v, point));
    if cross(a, b, c) != 0.0
        && (sides.iter().all(|&side| side >= 0.0) || sides.iter().all(|&side| side <= 0.0))
    {
        return 0.0;
    }
    edges
        .into_iter()
        .map(|(u, v)| distance_sq(point, u, v))
        .fold(f64::INFINITY, f64::min)
}

fn distance_sq(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let [dx, dz] = [b[0] - a[0], b[1] - a[1]];
    let from_a = [point[0] - a[0], point[1] - a[1]];
    let length_sq = norm_sq([dx, dz]);
    if length_sq == 0.0 {
        return norm_sq(from_a);
    }
    let fraction = ((from_a[0] * dx + from_a[1] * dz) / length_sq).clamp(0.0, 1.0);
    norm_sq([from_a[0] - fraction * dx, from_a[1] - fraction * dz])
}

fn norm_sq([x, z]: [f64; 2]) -> f64 {
    x * x + z * z
}
