//! The original Pobedy-area pedestrian crossing uses the existing carriageway surface.

use super::{CityExtract, MapMaterial, PointMm, Tile, WayUse, WorldVertex, invalid, junction};
use crate::{
    chunks::ChunkId,
    tile_data::{Facet, encode},
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};

const TILE: ChunkId = ChunkId { x: 12, z: -19 };
const SOURCE_TILE: &str = "a21c435a2e50d87804757078cb63c18fd12a85d62c5ff878a08704e85701982b";
const NODE: i64 = 3_644_951_639;
const FOOTWAY: i64 = 514_584_808;
const CARRIAGEWAY: i64 = 363_377_787;
const CENTRE: [i32; 2] = [3_179_033, -4_696_565];
const FOOTWAY_XZ: [[i32; 2]; 3] = [[3_176_739, -4_702_683], CENTRE, [3_182_204, -4_687_465]];
const FOOTWAY_REFS: [i64; 3] = [5_027_020_690, NODE, 5_027_020_689];
const ROAD_REFS: [i64; 9] = [
    3_675_474_880,
    6_115_918_695,
    3_040_764_918,
    6_115_918_694,
    NODE,
    6_221_718_145,
    4_424_953_499,
    6_221_718_143,
    3_040_764_919,
];
const ORIGINAL_SIDEWALK: [usize; 7] = [1143, 1144, 1145, 1179, 1180, 1181, 1182];
const ROAD_CUTTERS: std::ops::RangeInclusive<usize> = 1097..=1105;
const PATH_FACETS: std::ops::RangeInclusive<usize> = 1373..=1378;

type Face = [WorldVertex; 3];
type Changes = BTreeMap<Face, Vec<Face>>;

pub(super) fn apply(city: &CityExtract, tiles: &mut [Tile]) -> io::Result<()> {
    if !verified(city) {
        return Ok(());
    }
    let tile = tiles
        .iter_mut()
        .find(|tile| tile.id == TILE)
        .ok_or_else(|| invalid("OSM 3644951639: отсутствует тайл перехода"))?;
    trim_exact_tile(tile)?;
    pavement_slit::close_exact_tile(tile)
}

fn verified(city: &CityExtract) -> bool {
    let (Some(node), Some(foot), Some(road)) = (
        city.points.get(&NODE),
        city.ways.get(&FOOTWAY),
        city.ways.get(&CARRIAGEWAY),
    ) else {
        return false;
    };
    let tags = |found: &[(String, String)], wanted: &[(&str, &str)]| {
        found.len() == wanted.len()
            && wanted
                .iter()
                .all(|&(key, value)| found.iter().any(|(k, v)| k == key && v == value))
    };
    let at_mm = |point| PointMm::from_projection(point).map(|p| [p.x, p.z]);
    city.header.timestamp == Some(1_795_555_283)
        && at_mm(node.position) == Some(CENTRE)
        && tags(
            &node.tags,
            &[("highway", "crossing"), ("crossing", "uncontrolled")],
        )
        && foot.geometry.uses.contains(&WayUse::Road)
        && foot.geometry.source_nodes == FOOTWAY_REFS
        && foot
            .geometry
            .positions
            .iter()
            .copied()
            .map(at_mm)
            .eq(FOOTWAY_XZ.map(Some))
        && tags(
            &foot.tags,
            &[("highway", "footway"), ("footway", "crossing")],
        )
        && road.geometry.uses.contains(&WayUse::Road)
        && road.geometry.source_nodes == ROAD_REFS
        && road.geometry.positions.get(4).copied().and_then(at_mm) == Some(CENTRE)
        && tags(
            &road.tags,
            &[
                ("highway", "tertiary"),
                ("lanes", "3"),
                ("maxspeed", "60"),
                ("oneway", "yes"),
                ("surface", "asphalt"),
            ],
        )
}

pub(super) fn trim_exact_tile(tile: &mut Tile) -> io::Result<()> {
    if tile.id != TILE || format!("{:x}", Sha256::digest(encode(tile)?)) != SOURCE_TILE {
        return Err(invalid("OSM 3644951639: изменён исходный рельеф перехода"));
    }
    let exact = |material: MapMaterial, ordinals: &[usize]| {
        ordinals
            .iter()
            .map(|&ordinal| {
                tile.lods[0]
                    .get(ordinal)
                    .filter(|facet| {
                        facet.material == material as u16
                            && tile.collision.contains(&facet.triangle)
                    })
                    .map(|facet| facet.triangle)
                    .ok_or_else(|| invalid("OSM 3644951639: не найдена точная грань"))
            })
            .collect::<io::Result<Vec<_>>>()
    };
    let footway = exact(MapMaterial::Road, &PATH_FACETS.collect::<Vec<_>>())?;
    let roads = exact(MapMaterial::Road, &ROAD_CUTTERS.collect::<Vec<_>>())?;
    let sidewalks = exact(MapMaterial::Sidewalk, &ORIGINAL_SIDEWALK)?;
    for face in &footway {
        if tile.collision.iter().filter(|old| *old == face).count() != 1
            || tile.lods.iter().any(|lod| {
                lod.iter()
                    .filter(|f| f.material == MapMaterial::Road as u16 && &f.triangle == face)
                    .count()
                    != 1
            })
        {
            return Err(invalid(
                "OSM 3644951639: потеряна отдельная грань пешеходного настила",
            ));
        }
    }
    let clips = |cutters: &[Face]| {
        footway
            .iter()
            .copied()
            .map(|face| {
                (
                    face,
                    junction::trim_projected_road(face, cutters.iter().copied()),
                )
            })
            .collect::<Changes>()
    };
    let near_cutters = roads.iter().chain(&sidewalks).copied().collect::<Vec<_>>();
    let mut near = clips(&near_cutters);
    for point in near.values_mut().flatten().flatten() {
        stitch_outer_sidewalk(point);
    }
    // Far already omits Sidewalk. Keep the original footway there wherever
    // this LOD has no authoritative visible road above it.
    let far = clips(&roads);
    for (level, changes) in tile.lods.iter_mut().zip([&near, &near, &far]) {
        let original = std::mem::take(level);
        for facet in original {
            if facet.material == MapMaterial::Road as u16
                && let Some(fragments) = changes.get(&facet.triangle)
            {
                level.extend(fragments.iter().map(|&triangle| Facet {
                    material: facet.material,
                    triangle,
                }));
            } else {
                level.push(facet);
            }
        }
    }
    for face in std::mem::take(&mut tile.collision) {
        if let Some(fragments) = near.get(&face) {
            tile.collision.extend(fragments.iter().copied());
        } else {
            tile.collision.push(face);
        }
    }
    Ok(())
}

// These two signed outside edges come from the existing eastern sidewalk,
// with X sorted ascending and the sidewalk on their smaller-Z side. The
// footprint cut is continuous until conversion to integer millimetres.
// A shorter-Z one-cell snap closes a rounded contact there, where the
// original sidewalk still sits above the footway. Internal road edges
// never get widened, and both render and physics share the same snap.
fn stitch_outer_sidewalk(point: &mut WorldVertex) {
    const EDGES: [[[i32; 2]; 2]; 2] = [
        [[102_061, 176_905], [109_564, 174_230]],
        [[109_564, 174_230], [116_367, 171_585]],
    ];
    let [x, _, z] = *point;
    for [[ax, az], [bx, bz]] in EDGES {
        if x > ax && x < bx {
            let dx = i64::from(bx - ax);
            let side = dx * i64::from(z - az) - i64::from(bz - az) * i64::from(x - ax);
            if side > 0 && side <= dx {
                point[2] -= 1;
                break;
            }
        }
    }
}

mod pavement_slit;
