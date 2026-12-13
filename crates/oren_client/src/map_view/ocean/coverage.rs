//! Tile-aligned exterior water without scanning a dense map-sized grid.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Range,
};

/// The 40.96 km reserve exceeds the maximum clear-weather visibility.
const HORIZON_TILES: i64 = 160;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Patch {
    pub(super) x: Range<i64>,
    pub(super) z: Range<i64>,
}

pub(super) fn exterior(tiles: impl IntoIterator<Item = [i32; 2]>) -> Vec<Patch> {
    let mut rows: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
    for [x, z] in tiles {
        rows.entry(z).or_default().insert(x);
    }
    let Some((&first_z, _)) = rows.first_key_value() else {
        return Vec::new();
    };
    let Some((&last_z, _)) = rows.last_key_value() else {
        return Vec::new();
    };
    let min_x = rows
        .values()
        .filter_map(BTreeSet::first)
        .copied()
        .min()
        .unwrap_or(0);
    let max_x = rows
        .values()
        .filter_map(BTreeSet::last)
        .copied()
        .max()
        .unwrap_or(0);
    let extent = i64::from(min_x) - HORIZON_TILES..i64::from(max_x) + 1 + HORIZON_TILES;
    let mut bands = Vec::with_capacity(rows.len());
    let mut patches = Vec::new();
    let mut north = i64::from(first_z) - HORIZON_TILES;
    for (z, occupied) in rows {
        let z = i64::from(z);
        if north < z {
            bands.push(single(&mut patches, extent.clone(), north..z));
        }
        let start = patches.len();
        let mut west = extent.start;
        for x in occupied.into_iter().map(i64::from) {
            if west < x {
                patches.push(Patch {
                    x: west..x,
                    z: z..z + 1,
                });
            }
            west = x + 1;
        }
        patches.push(Patch {
            x: west..extent.end,
            z: z..z + 1,
        });
        bands.push(start..patches.len());
        north = z + 1;
    }
    bands.push(single(
        &mut patches,
        extent,
        north..i64::from(last_z) + 1 + HORIZON_TILES,
    ));

    let mut connections = vec![Vec::new(); patches.len()];
    for band in bands.windows(2) {
        connect(&patches, band[0].clone(), band[1].clone(), &mut connections);
    }
    let mut outside = vec![false; patches.len()];
    // The first band is the entirely empty strip north of every catalog tile.
    outside[0] = true;
    let mut pending = VecDeque::from([0]);
    while let Some(part) = pending.pop_front() {
        for &next in &connections[part] {
            if !outside[next] {
                outside[next] = true;
                pending.push_back(next);
            }
        }
    }
    patches
        .into_iter()
        .zip(outside)
        .filter_map(|(patch, accepted)| accepted.then_some(patch))
        .collect()
}

fn single(patches: &mut Vec<Patch>, x: Range<i64>, z: Range<i64>) -> Range<usize> {
    let start = patches.len();
    patches.push(Patch { x, z });
    start..start + 1
}

fn connect(
    patches: &[Patch],
    upper: Range<usize>,
    lower: Range<usize>,
    connections: &mut [Vec<usize>],
) {
    let (mut top, mut bottom) = (upper.start, lower.start);
    while top < upper.end && bottom < lower.end {
        let (a, b) = (&patches[top].x, &patches[bottom].x);
        // Positive interval overlap is a common edge. A corner alone cannot
        // connect an enclosed missing tile to the sea.
        if a.start < b.end && b.start < a.end {
            connections[top].push(bottom);
            connections[bottom].push(top);
        }
        if a.end <= b.end {
            top += 1;
        }
        if b.end <= a.end {
            bottom += 1;
        }
    }
}
