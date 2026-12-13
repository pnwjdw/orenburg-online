//! Stitch a measured gap between adjoining paved sections of the signed crossing.

use super::{Face, MapMaterial, TILE, Tile, invalid};
use crate::tile_data::{Facet, encode};
use sha2::{Digest, Sha256};
use std::io;

const TRIMMED_TILE: &str = "902b51dbf6a016305b6654af1d188f5e22b28682190b4ff52a37bd53cf8d2d88";

const SOUTH_WEST: [i32; 3] = [109_260, 38_453, 176_864];
const SOUTH_SPLIT: [i32; 3] = [110_398, 38_453, 176_468];
const SOUTH_EAST: [i32; 3] = [111_148, 38_453, 176_206];
const NORTH_WEST: [i32; 3] = [109_232, 38_453, 176_769];
const NORTH_EAST: [i32; 3] = [111_176, 38_453, 176_300];
// The signed south and north cuts intersect at 110213.444 / 176532.222 mm.
// A shared integer vertex keeps both trimmed edge segments sewn exactly.
const SEAM_START: [i32; 3] = [110_213, 38_453, 176_532];

const SOUTH_NEAR: Face = [[109_410, 38_432, 174_284], SOUTH_WEST, SOUTH_SPLIT];
const SOUTH_FAR: Face = [[109_434, 38_428, 173_880], SOUTH_WEST, SOUTH_SPLIT];
const NORTH: Face = [NORTH_EAST, NORTH_WEST, [110_841, 38_508, 183_440]];
const FILL: [Face; 2] = [
    [SEAM_START, NORTH_EAST, SOUTH_SPLIT],
    [SOUTH_SPLIT, NORTH_EAST, SOUTH_EAST],
];

pub(super) fn close_exact_tile(tile: &mut Tile) -> io::Result<()> {
    if tile.id != TILE || format!("{:x}", Sha256::digest(encode(tile)?)) != TRIMMED_TILE {
        return Err(invalid("OSM 3644951639: изменена исходная щель настила"));
    }
    let road = MapMaterial::Road as u16;
    let stitch = |lod: &[Facet], south| {
        stitch_faces(
            lod,
            south,
            |facet| (facet.material == road).then_some(facet.triangle),
            |triangle| Facet {
                material: road,
                triangle,
            },
        )
    };
    let [near, medium, far] = &tile.lods;
    let lods = [
        stitch(near, SOUTH_NEAR)?,
        stitch(medium, SOUTH_NEAR)?,
        stitch(far, SOUTH_FAR)?,
    ];
    let collision = stitch_faces(&tile.collision, SOUTH_NEAR, |face| Some(*face), |face| face)?;
    tile.lods = lods;
    tile.collision = collision;
    Ok(())
}

fn stitch_faces<T: Clone>(
    original: &[T],
    south: Face,
    geometry: impl Fn(&T) -> Option<Face>,
    with_face: impl Fn(Face) -> T,
) -> io::Result<Vec<T>> {
    let [inner, start, end] = south;
    let [ne, nw, north_inner] = NORTH;
    let replacement = [
        (
            south,
            [[inner, start, SEAM_START], [inner, SEAM_START, end]],
        ),
        (
            NORTH,
            [[ne, SEAM_START, north_inner], [SEAM_START, nw, north_inner]],
        ),
    ];
    let mut seen = [0; 2];
    let mut result = Vec::with_capacity(original.len() + 4);
    for element in original {
        let face = geometry(element);
        if let Some((index, (_, split))) = replacement
            .iter()
            .enumerate()
            .find(|(_, (old, _))| face.as_ref() == Some(old))
        {
            seen[index] += 1;
            result.extend(split.iter().copied().map(&with_face));
        } else {
            result.push(element.clone());
        }
    }
    if seen != [1, 1] {
        return Err(invalid(
            "OSM 3644951639: изменены точные грани по краям щели",
        ));
    }
    result.extend(FILL.into_iter().map(with_face));
    Ok(result)
}
