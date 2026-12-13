//! Continue opaque bed depth below the transparent exterior water.

use super::coverage::Patch;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};
use oren_mapgen::{chunks::ChunkId, projection::HorizontalPoint, terrain::fallback_height};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

type Xz = [i64; 2];

/// The terrain LODs all retain the generator's 16 m border samples.
const TERRAIN_BORDER_STEP_M: usize = 16;

pub(super) fn mesh(patches: &[Patch], catalog: &BTreeSet<[i32; 2]>) -> io::Result<Mesh> {
    let (positions, indices) = triangulate(patches, catalog)?;
    let normals = positions
        .iter()
        .map(|&[x, _, z]| {
            let (x, z) = (f64::from(x), f64::from(z));
            let dx = (height(x + 1.0, z)? - height(x - 1.0, z)?) * 0.5;
            let dz = (height(x, z + 1.0)? - height(x, z - 1.0)?) * 0.5;
            Ok(Vec3::new(-dx as f32, 1.0, -dz as f32)
                .normalize()
                .to_array())
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_indices(Indices::U32(indices)))
}

fn height(x_m: f64, z_m: f64) -> io::Result<f64> {
    // The generator's underwater profile is saturated at -45 m signed shore
    // distance. The exterior starts beyond the published 440 m coastal band.
    fallback_height(HorizontalPoint { x_m, z_m }, -45.0)
        .ok_or_else(|| io::Error::other("Некорректная координата дна дальнего моря"))
}

fn vertex([x, z]: Xz) -> io::Result<[f32; 3]> {
    let mm = (height(x as f64, z as f64)? * 1_000.0).round();
    Ok([x as f32, (mm / 1_000.0) as f32, z as f32])
}

fn triangulate(
    patches: &[Patch],
    catalog: &BTreeSet<[i32; 2]>,
) -> io::Result<(Vec<[f32; 3]>, Vec<u32>)> {
    let [width_mm, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let width = width_mm / 1_000;
    let mut samples = EdgeSamples::default();
    for patch in patches {
        let ring = ring(patch, width);
        for (a, b) in edges(ring) {
            samples.insert(a, b, false);
        }
    }
    for &[x, z] in catalog {
        let [x, z] = [i64::from(x), i64::from(z)];
        let adjacent = [[x - 1, z], [x, z + 1], [x + 1, z], [x, z - 1]];
        let ring = rectangle(x * width, (x + 1) * width, z * width, (z + 1) * width);
        for ((a, b), [neighbor_x, neighbor_z]) in edges(ring).zip(adjacent) {
            if let (Ok(neighbor_x), Ok(neighbor_z)) =
                (i32::try_from(neighbor_x), i32::try_from(neighbor_z))
                && catalog.contains(&[neighbor_x, neighbor_z])
            {
                continue;
            }
            samples.insert(a, b, true);
        }
    }
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let mut rim = Vec::new();
    for patch in patches {
        rim.clear();
        let corners = ring(patch, width);
        for (a, b) in edges(corners) {
            samples.extend_edge(a, b, &mut rim);
        }
        let [a, _, c, _] = corners;
        let center = [(a[0] + c[0]) / 2, (a[1] + c[1]) / 2];
        let end = u32::try_from(positions.len() + rim.len() + 1)
            .map_err(|_| io::Error::other("Переполнены вершины дна дальнего моря"))?;
        let center_index = end - rim.len() as u32 - 1;
        let first = center_index + 1;
        positions.push(vertex(center)?);
        for &point in &rim {
            positions.push(vertex(point)?);
        }
        for current in first..end - 1 {
            indices.extend([center_index, current, current + 1]);
        }
        indices.extend([center_index, end - 1, first]);
    }
    Ok((positions, indices))
}

fn ring(patch: &Patch, width: i64) -> [Xz; 4] {
    rectangle(
        patch.x.start * width,
        patch.x.end * width,
        patch.z.start * width,
        patch.z.end * width,
    )
}

fn rectangle(left: i64, right: i64, north: i64, south: i64) -> [Xz; 4] {
    [[left, north], [left, south], [right, south], [right, north]]
}

fn edges(ring: [Xz; 4]) -> impl Iterator<Item = (Xz, Xz)> {
    let [a, b, c, d] = ring;
    [(a, b), (b, c), (c, d), (d, a)].into_iter()
}

#[derive(Default)]
struct EdgeSamples {
    lines: [BTreeMap<i64, BTreeSet<i64>>; 2],
}

impl EdgeSamples {
    fn insert(&mut self, a: Xz, b: Xz, terrain_border: bool) {
        let fixed = usize::from(a[0] != b[0]);
        let along = 1 - fixed;
        let low = a[along].min(b[along]);
        let high = a[along].max(b[along]);
        let points = self.lines[fixed].entry(a[fixed]).or_default();
        points.extend([low, high]);
        if terrain_border {
            points.extend((low..high).step_by(TERRAIN_BORDER_STEP_M));
        }
    }

    fn extend_edge(&self, a: Xz, b: Xz, rim: &mut Vec<Xz>) {
        let fixed = usize::from(a[0] != b[0]);
        let along = 1 - fixed;
        let points = &self.lines[fixed][&a[fixed]];
        let low = a[along].min(b[along]);
        let high = a[along].max(b[along]);
        let point = |&value| {
            let mut point = a;
            point[along] = value;
            point
        };
        if a[along] < b[along] {
            rim.extend(points.range(low..high).map(point));
        } else {
            rim.extend(
                points
                    .range((
                        std::ops::Bound::Excluded(low),
                        std::ops::Bound::Included(high),
                    ))
                    .rev()
                    .map(point),
            );
        }
    }
}
