//! Two verified portals and a bounded liner for one source-tagged building passage.

use super::{CityExtract, MapMaterial, PointMm, Tile, WayUse, WorldVertex, invalid};
use crate::tile_data::{
    Facet, encode,
    passage_finish::{AXIS, CUTS, PATH, TILE, mark},
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, io};

const BUILDING: i64 = 86_400_866;
const PARENT_TILE: &str = "ed69a3d505d98b405893161a742d483749f9ee483a56a730a37c30d6160052b1";
const BASE: i32 = 24_178;
const TOP: i32 = 52_178;
// Local game-design clearance; OSM pins the footway, but supplies no dimensions.
const HEAD: i32 = 28_000;

type Point = [i32; 2];
type Edge = [Point; 2];
type Face = [WorldVertex; 3];

const OWNER_RING: [Point; 22] = [
    [2_317_281, -126_127],
    [2_322_158, -117_762],
    [2_339_442, -88_107],
    [2_342_910, -82_157],
    [2_344_562, -79_320],
    [2_362_628, -89_798],
    [2_359_409, -95_327],
    AXIS[0],
    [2_462_887, -155_325],
    [2_460_069, -160_163],
    [2_479_508, -171_433],
    [2_476_012, -177_428],
    [2_496_521, -189_332],
    [2_489_523, -201_334],
    [2_469_518, -189_742],
    [2_471_991, -185_504],
    [2_451_986, -173_900],
    [2_455_412, -168_016],
    AXIS[1],
    [2_348_090, -105_791],
    [2_331_448, -134_345],
    [2_317_281, -126_127],
];

// Wall edge direction here is the exact mesh winding, not the ring traversal.
const PORTAL_EDGES: [(Edge, Point); 4] = [
    ([AXIS[0], [2_359_409, -95_327]], CUTS[0][0]),
    ([[2_462_887, -155_325], AXIS[0]], CUTS[0][1]),
    ([[2_348_090, -105_791], AXIS[1]], CUTS[1][0]),
    ([AXIS[1], [2_455_412, -168_016]], CUTS[1][1]),
];

pub(super) fn apply(city: &CityExtract, tiles: &mut [Tile]) -> io::Result<()> {
    if !matches_source(city) {
        return Ok(());
    }
    let tile = tiles
        .iter_mut()
        .find(|tile| tile.id == TILE)
        .ok_or_else(|| invalid("OSM 296881385: отсутствует закреплённый тайл прохода"))?;
    open(tile)?;
    mark(tile);
    Ok(())
}

fn matches_source(city: &CityExtract) -> bool {
    let (Some(path), Some(owner)) = (city.ways.get(&PATH), city.ways.get(&BUILDING)) else {
        return false;
    };
    if city.header.timestamp != Some(1_795_555_283)
        || path.geometry.source_nodes != [3_006_890_517, 3_006_890_518]
        || !path.geometry.uses.contains(&WayUse::Road)
        || !owner
            .geometry
            .uses
            .iter()
            .any(|kind| matches!(kind, WayUse::Building | WayUse::BuildingPart))
        || path.tags.len() != 3
        || ![
            ("highway", "footway"),
            ("surface", "asphalt"),
            ("tunnel", "building_passage"),
        ]
        .into_iter()
        .all(|(key, value)| path.tags.iter().any(|(k, v)| k == key && v == value))
    {
        return false;
    }
    let projected = |points: &[crate::projection::HorizontalPoint]| {
        points
            .iter()
            .copied()
            .map(|p| PointMm::from_projection(p).map(|p| [p.x, p.z]))
            .collect::<Option<Vec<_>>>()
    };
    let Some(ring) = projected(&owner.geometry.positions) else {
        return false;
    };
    projected(&path.geometry.positions).as_deref() == Some(AXIS.as_slice())
        && ring.len() == OWNER_RING.len()
        && ring.first() == ring.last()
        && edges(&ring) == edges(&OWNER_RING)
}

fn edges(ring: &[Point]) -> BTreeSet<Edge> {
    ring.windows(2)
        .map(|pair| {
            let mut edge = [pair[0], pair[1]];
            edge.sort_unstable();
            edge
        })
        .collect()
}

fn open(tile: &mut Tile) -> io::Result<()> {
    if tile.id != TILE || format!("{:x}", Sha256::digest(encode(tile)?)) != PARENT_TILE {
        return Err(invalid(
            "OSM 296881385: геометрия и физическая опора исходного тайла изменены",
        ));
    }
    let (removed, added) = portal_faces();
    if removed.iter().any(|triangle| {
        tile.collision.iter().filter(|&old| old == triangle).count() != 1
            || tile.lods.iter().any(|level| {
                level
                    .iter()
                    .filter(|facet| {
                        facet.material == MapMaterial::BuildingWall as u16
                            && &facet.triangle == triangle
                    })
                    .count()
                    != 1
            })
    }) {
        return Err(invalid(
            "OSM 296881385: не найдены восемь точных стеновых граней",
        ));
    }
    for lod in &mut tile.lods {
        lod.retain(|facet| {
            facet.material != MapMaterial::BuildingWall as u16 || !removed.contains(&facet.triangle)
        });
        lod.extend(added.iter().cloned());
    }
    tile.collision
        .retain(|triangle| !removed.contains(triangle));
    tile.collision
        .extend(added.iter().map(|facet| facet.triangle));
    Ok(())
}

fn portal_faces() -> (BTreeSet<Face>, Vec<Facet>) {
    let mut removed = BTreeSet::new();
    let mut added = Vec::new();
    for ([a, b], cut) in PORTAL_EDGES {
        removed.extend(wall(a, b, BASE, TOP));
        let (side, lintel) = if AXIS.contains(&a) {
            (exterior_side(cut, b, true), wall(a, cut, HEAD, TOP))
        } else {
            (exterior_side(a, cut, false), wall(cut, b, HEAD, TOP))
        };
        extend(&mut added, MapMaterial::BuildingWall, side);
        extend(&mut added, MapMaterial::BuildingWall, lintel);
    }
    let [[a_left, a_right], [b_left, b_right]] = CUTS;
    extend(
        &mut added,
        MapMaterial::BuildingWall,
        wall(b_left, a_left, BASE, HEAD),
    );
    extend(
        &mut added,
        MapMaterial::BuildingWall,
        wall(a_right, b_right, BASE, HEAD),
    );
    let [a, b, c, d] = [a_left, b_left, b_right, a_right].map(|p| local(p, HEAD));
    // Downwards-facing inner ceiling. The original external roof is untouched.
    extend(
        &mut added,
        MapMaterial::BuildingRoof,
        [[a, b, c], [a, c, d]],
    );
    (removed, added)
}

fn extend<const N: usize>(out: &mut Vec<Facet>, material: MapMaterial, faces: [Face; N]) {
    out.extend(faces.map(|triangle| Facet {
        material: material as u16,
        triangle,
    }));
}

fn exterior_side(a: Point, b: Point, cut_at_a: bool) -> [Face; 3] {
    let [base_a, top_a] = [BASE, TOP].map(|y| local(a, y));
    let [base_b, top_b] = [BASE, TOP].map(|y| local(b, y));
    if cut_at_a {
        let junction = local(a, HEAD);
        [
            [base_a, junction, base_b],
            [junction, top_a, top_b],
            [junction, top_b, base_b],
        ]
    } else {
        let junction = local(b, HEAD);
        [
            [base_a, top_a, junction],
            [top_a, top_b, junction],
            [base_a, junction, base_b],
        ]
    }
}

fn wall(a: Point, b: Point, bottom: i32, top: i32) -> [Face; 2] {
    let [a, at, b, bt] = [
        local(a, bottom),
        local(a, top),
        local(b, bottom),
        local(b, top),
    ];
    [[a, at, bt], [a, bt, b]]
}

fn local([x, z]: Point, y: i32) -> WorldVertex {
    [x - 2_304_000, y, z + 256_000]
}
