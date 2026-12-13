//! Yard, park and roadside verge trees for tiles whose OpenStreetMap source
//! maps few individual trees (§6 greenery). The placement is a pure function
//! of the signed tile, so every process that reads the tile (client and,
//! later, server collision) obtains the same trees.

use super::{Facet, Tile};
use crate::{material::MapMaterial, tile_mesh::WorldVertex};

/// Grid spacing on vegetated (`Green`) ground, millimetres.
const GREEN_SPACING_MM: i32 = 9_000;
/// Grid spacing on bare ground between buildings, millimetres.
const TERRAIN_SPACING_MM: i32 = 14_000;
/// Share of bare-ground candidates that become trees.
const TERRAIN_SHARE: u32 = 55;
/// No pavement within this distance of a trunk (crown over the verge only).
const PAVEMENT_CLEARANCE_MM: i32 = 2_500;
/// No roof or water within this distance (crowns clear the walls).
const COVER_CLEARANCE_MM: i32 = 4_200;
/// Index bucket size, millimetres.
const BUCKET_MM: i32 = 8_000;
/// Most generated trees in one tile.
pub const MAX_URBAN_TREES: usize = 900;

/// A generated tree: trunk base in tile millimetres and a stable seed for
/// its size, form and rotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UrbanTree {
    /// Trunk base, tile-local millimetres.
    pub base: WorldVertex,
    /// Stable per-tree seed.
    pub seed: u32,
}

fn hash(x: i64, z: i64, salt: u64) -> u64 {
    let mut v = (x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ (z as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f)
        ^ salt;
    v ^= v >> 31;
    v = v.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v ^ (v >> 29)
}

fn height_at([a, b, c]: [WorldVertex; 3], [x, z]: [i32; 2]) -> Option<i32> {
    let (ax, az, bx, bz, cx, cz) = (
        f64::from(a[0]),
        f64::from(a[2]),
        f64::from(b[0]),
        f64::from(b[2]),
        f64::from(c[0]),
        f64::from(c[2]),
    );
    let det = (bz - cz) * (ax - cx) + (cx - bx) * (az - cz);
    if det.abs() < 1.0 {
        return None;
    }
    let (px, pz) = (f64::from(x), f64::from(z));
    let l1 = ((bz - cz) * (px - cx) + (cx - bx) * (pz - cz)) / det;
    let l2 = ((cz - az) * (px - cx) + (ax - cx) * (pz - cz)) / det;
    let l3 = 1.0 - l1 - l2;
    let eps = -1e-9;
    (l1 >= eps && l2 >= eps && l3 >= eps).then(|| {
        (l1 * f64::from(a[1]) + l2 * f64::from(b[1]) + l3 * f64::from(c[1])).round() as i32
    })
}

/// Facets bucketed by their X/Z bounds for fast point queries.
struct Index<'a> {
    origin: [i32; 2],
    columns: i32,
    rows: i32,
    buckets: Vec<Vec<&'a Facet>>,
}

impl<'a> Index<'a> {
    fn new(facets: &'a [Facet]) -> Option<Self> {
        let mut low = [i32::MAX; 2];
        let mut high = [i32::MIN; 2];
        for facet in facets {
            for v in facet.triangle {
                low = [low[0].min(v[0]), low[1].min(v[2])];
                high = [high[0].max(v[0]), high[1].max(v[2])];
            }
        }
        if low[0] > high[0] {
            return None;
        }
        let columns = ((high[0] - low[0]) / BUCKET_MM + 1).clamp(1, 512);
        let rows = ((high[1] - low[1]) / BUCKET_MM + 1).clamp(1, 512);
        let mut buckets = vec![Vec::new(); (columns * rows) as usize];
        for facet in facets {
            let xs = facet.triangle.map(|v| v[0]);
            let zs = facet.triangle.map(|v| v[2]);
            let (x0, x1) = (xs.iter().min()?, xs.iter().max()?);
            let (z0, z1) = (zs.iter().min()?, zs.iter().max()?);
            let c0 = ((x0 - low[0]) / BUCKET_MM).clamp(0, columns - 1);
            let c1 = ((x1 - low[0]) / BUCKET_MM).clamp(0, columns - 1);
            let r0 = ((z0 - low[1]) / BUCKET_MM).clamp(0, rows - 1);
            let r1 = ((z1 - low[1]) / BUCKET_MM).clamp(0, rows - 1);
            for row in r0..=r1 {
                for column in c0..=c1 {
                    buckets[(row * columns + column) as usize].push(facet);
                }
            }
        }
        Some(Self {
            origin: low,
            columns,
            rows,
            buckets,
        })
    }

    fn at(&self, [x, z]: [i32; 2]) -> &[&'a Facet] {
        let column = (x - self.origin[0]).div_euclid(BUCKET_MM);
        let row = (z - self.origin[1]).div_euclid(BUCKET_MM);
        if !(0..self.columns).contains(&column) || !(0..self.rows).contains(&row) {
            return &[];
        }
        &self.buckets[(row * self.columns + column) as usize]
    }

    /// Top surface classes at a point: (ground height, paved height, cover height).
    fn sample(&self, at: [i32; 2]) -> (Option<(i32, MapMaterial)>, Option<i32>, Option<i32>) {
        let mut ground = None::<(i32, MapMaterial)>;
        let mut paved = None::<i32>;
        let mut cover = None::<i32>;
        for facet in self.at(at) {
            let Ok(material) = MapMaterial::try_from(facet.material) else {
                continue;
            };
            let Some(y) = height_at(facet.triangle, at) else {
                continue;
            };
            match material {
                MapMaterial::Terrain | MapMaterial::Green => {
                    if ground.is_none_or(|(height, _)| y > height) {
                        ground = Some((y, material));
                    }
                }
                MapMaterial::Road
                | MapMaterial::Sidewalk
                | MapMaterial::Rail
                | MapMaterial::RoadMarking => paved = paved.max(Some(y)),
                MapMaterial::BuildingRoof | MapMaterial::BuildingWall | MapMaterial::Water => {
                    cover = cover.max(Some(y));
                }
            }
        }
        (ground, paved, cover)
    }
}

fn ring(at: [i32; 2], radius: i32) -> [[i32; 2]; 8] {
    let d = radius * 7 / 10;
    [
        [at[0] + radius, at[1]],
        [at[0] - radius, at[1]],
        [at[0], at[1] + radius],
        [at[0], at[1] - radius],
        [at[0] + d, at[1] + d],
        [at[0] - d, at[1] + d],
        [at[0] + d, at[1] - d],
        [at[0] - d, at[1] - d],
    ]
}

/// Generated trees of one tile, in a deterministic order.
pub fn urban_trees(tile: &Tile, tile_width_mm: i32) -> Vec<UrbanTree> {
    let facets = &tile.lods[0];
    let Some(index) = Index::new(facets) else {
        return Vec::new();
    };
    // Mapped trees already standing here keep their ground to themselves.
    let mapped: Vec<[i32; 2]> = tile
        .objects
        .iter()
        .filter(|object| object.kind == super::TREE_OSM || object.kind == super::TREE_WOODLAND)
        .map(|object| [object.point[0], object.point[2]])
        .collect();
    let [origin_x, origin_z] = tile.id.origin_mm();
    let mut trees = Vec::new();
    for (spacing, salt) in [(GREEN_SPACING_MM, 0x51_u64), (TERRAIN_SPACING_MM, 0x7b_u64)] {
        let cells = tile_width_mm / spacing;
        for row in 0..cells {
            for column in 0..cells {
                if trees.len() >= MAX_URBAN_TREES {
                    return trees;
                }
                // A global cell identity keeps neighbouring tiles consistent.
                let gx = origin_x + i64::from(column * spacing);
                let gz = origin_z + i64::from(row * spacing);
                let h = hash(gx, gz, salt);
                let jitter = |bits: u64| ((bits % 1000) as i32 - 500) * spacing / 1400;
                let at = [
                    column * spacing + spacing / 2 + jitter(h),
                    row * spacing + spacing / 2 + jitter(h >> 20),
                ];
                if !(0..tile_width_mm).contains(&at[0]) || !(0..tile_width_mm).contains(&at[1]) {
                    continue;
                }
                let (ground, paved, cover) = index.sample(at);
                let Some((y, material)) = ground else {
                    continue;
                };
                let wanted = match material {
                    MapMaterial::Green => salt == 0x51,
                    MapMaterial::Terrain => {
                        salt == 0x7b && (h >> 40) % 100 < u64::from(TERRAIN_SHARE)
                    }
                    _ => false,
                };
                if !wanted || y <= 0 || paved.is_some_and(|top| top >= y - 150) || cover.is_some() {
                    continue;
                }
                // Crowns stay off the pavement and clear of walls and water.
                let clear_pavement = ring(at, PAVEMENT_CLEARANCE_MM)
                    .into_iter()
                    .all(|point| index.sample(point).1.is_none_or(|top| top < y - 150));
                let clear_cover = ring(at, COVER_CLEARANCE_MM)
                    .into_iter()
                    .all(|point| index.sample(point).2.is_none());
                let clear_mapped = mapped.iter().all(|tree| {
                    let (dx, dz) = (i64::from(tree[0] - at[0]), i64::from(tree[1] - at[1]));
                    dx * dx + dz * dz > i64::from(spacing / 2).pow(2)
                });
                if clear_pavement && clear_cover && clear_mapped {
                    trees.push(UrbanTree {
                        base: [at[0], y, at[1]],
                        seed: (h >> 8) as u32,
                    });
                }
            }
        }
    }
    trees
}
