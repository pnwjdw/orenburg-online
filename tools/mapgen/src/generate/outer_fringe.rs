//! Reject the two verified fringe ways admitted by a millimetric land contact.

use super::point_mm;
use crate::{
    shoreline::Shoreline,
    ways::{ResolvedWay, WayUse},
};

const SNAPSHOT: i64 = 1_795_555_283;
// The two positive source contacts were about 94 mm and 46 mm. This bound
// applies only to the exact two signed closed rings.
const MAX_DRY_CORNER_M: f64 = 0.10;

const ZAURALNY_MM: [[i32; 2]; 4] = [
    [-12_633_662, -3_158_630],
    [-12_624_879, -3_134_286],
    [-12_607_906, -3_140_374],
    [-12_616_689, -3_164_729],
];

const POKROVKA_MM: [[i32; 2]; 4] = [
    [-8_281_796, -5_840_268],
    [-8_272_316, -5_844_325],
    [-8_277_907, -5_857_318],
    [-8_287_387, -5_853_262],
];

pub(super) fn mostly_outside(timestamp: Option<i64>, way: &ResolvedWay, shore: &Shoreline) -> bool {
    let expected = match way.id {
        557_826_555 => ZAURALNY_MM,
        557_351_349 => POKROVKA_MM,
        _ => return false,
    };
    let [a, b, c, d, last] = way.positions.as_slice() else {
        return false;
    };
    if timestamp != Some(SNAPSHOT) || way.uses != [WayUse::Building] || a != last {
        return false;
    }
    let corners = [*a, *b, *c, *d];
    let mut observed = [[0; 2]; 4];
    let mut dry = 0;
    for (&corner, target) in corners.iter().zip(&mut observed) {
        let Ok(mm) = point_mm(corner) else {
            return false;
        };
        *target = [mm.x, mm.z];
        if shore.within_island(corner) {
            dry += 1;
            if dry > 1
                || !shore
                    .signed_island_distance(corner)
                    .is_some_and(|distance| (0.0..=MAX_DRY_CORNER_M).contains(&distance))
            {
                return false;
            }
        }
    }
    // The source matches as a simple closed four-corner footprint. Accept either
    // winding and starting corner, but reject a different cyclic connection.
    if dry != 1 {
        return false;
    }
    let Some(start) = expected.iter().position(|point| *point == observed[0]) else {
        return false;
    };
    observed
        .iter()
        .enumerate()
        .all(|(i, point)| *point == expected[(start + i) % 4])
        || observed
            .iter()
            .enumerate()
            .all(|(i, point)| *point == expected[(start + 4 - i) % 4])
}
