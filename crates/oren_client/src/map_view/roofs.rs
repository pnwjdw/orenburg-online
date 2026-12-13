//! Roof colours by building. All roofs of a tile share one mesh and one
//! material; each connected roof gets a stable vertex colour from its size and
//! position: large flat roofs of apartment blocks are bitumen greys, small
//! roofs of houses, garages and kiosks are painted or galvanized metal.

mod components;

use super::{ChunkId, MapStorage, geometry::SurfaceMesh};
pub(super) use components::Cache;
use components::{Layout, Size};
use std::collections::BTreeMap;

/// Roof area (m²) from which a roof counts as an apartment or public block.
const LARGE_ROOF_M2: u64 = 350;

const BITUMEN: [[f32; 3]; 4] = [
    [0.27, 0.27, 0.28],
    [0.32, 0.31, 0.30],
    [0.36, 0.35, 0.34],
    [0.23, 0.24, 0.26],
];

const METAL: [[f32; 3]; 6] = [
    [0.60, 0.62, 0.63],
    [0.48, 0.24, 0.18],
    [0.24, 0.38, 0.27],
    [0.42, 0.31, 0.22],
    [0.33, 0.41, 0.48],
    [0.55, 0.20, 0.16],
];

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn mix(seed: u64) -> u64 {
    let mut v = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ (v >> 31)
}

fn colour(size: Size) -> [f32; 4] {
    let [x, z] = size.anchor;
    let seed = mix((x as u64).wrapping_mul(0x1000_0001) ^ (z as u64));
    let large = size.area_twice_mm2 >= 2_000_000 * LARGE_ROOF_M2;
    let palette = if large { &BITUMEN[..] } else { &METAL[..] };
    let [r, g, b] = palette[(seed % palette.len() as u64) as usize].map(|c| c.powf(2.2));
    [r, g, b, 1.]
}

pub(super) fn roof_colors(
    id: ChunkId,
    mesh: &mut SurfaceMesh,
    source: Option<(&MapStorage, &mut Cache)>,
) -> Vec<[f32; 4]> {
    let faces: Vec<_> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|tri| {
            tri.map(|index| mesh.positions[index as usize].map(|m| (m * 1000.).round() as i32))
        })
        .collect();
    let (owners, sizes) = Layout::new(id, &faces).resolve(id, source);
    let palette: Vec<_> = sizes.into_iter().map(colour).collect();
    let mut colors = vec![[0.; 4]; mesh.positions.len()];
    let mut split = BTreeMap::new();
    for (tri, owner) in mesh.indices.as_chunks_mut::<3>().0.iter_mut().zip(owners) {
        let color = palette[owner];
        for index in tri {
            let i = *index as usize;
            if colors[i][3] == 0. {
                colors[i] = color;
            } else if colors[i] != color {
                // Coplanar buildings touching at a single corner can share a
                // position and normal in the render mesh but have distinct paint.
                *index = *split.entry((*index, owner)).or_insert_with(|| {
                    mesh.positions.push(mesh.positions[i]);
                    mesh.normals.push(mesh.normals[i]);
                    colors.push(color);
                    (colors.len() - 1) as u32
                });
            }
        }
    }
    colors
}
