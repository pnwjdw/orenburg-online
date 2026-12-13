//! Smooth the interior of a submerged coastal terrain surface.
use super::{SurfaceBuilder, normal_area, unit_normal};
use oren_mapgen::{
    chunks::ChunkId, material::MapMaterial, tile_data::Facet, tile_mesh::WorldVertex,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn apply(facets: &[Facet], meshes: &mut BTreeMap<u16, SurfaceBuilder>) {
    if !facets
        .iter()
        .any(|facet| facet.material == MapMaterial::Water as u16)
        || !facets
            .iter()
            .any(|facet| ground(facet.material) && facet.triangle.iter().any(|point| point[1] >= 0))
    {
        return;
    }

    let shared = shared_normals(facets);
    for kind in [MapMaterial::Terrain, MapMaterial::Green] {
        if let Some(surface) = meshes.get_mut(&(kind as u16)) {
            for ((point, _), &index) in &surface.vertices {
                if let Some(normal) = shared.get(point) {
                    surface.mesh.normals[index as usize] = *normal;
                }
            }
        }
    }
}

fn ground(material: u16) -> bool {
    material == MapMaterial::Terrain as u16 || material == MapMaterial::Green as u16
}

fn shared_normals(facets: &[Facet]) -> BTreeMap<WorldVertex, [f32; 3]> {
    let [end, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let interior = |[x, _, z]: WorldVertex| {
        let span = 1..end;
        span.contains(&i64::from(x)) && span.contains(&i64::from(z))
    };

    let mut normals = BTreeMap::<WorldVertex, Option<[f64; 3]>>::new();
    let mut seen = BTreeSet::new();
    for facet in facets.iter().filter(|facet| ground(facet.material)) {
        let tri = facet.triangle;
        let raw = normal_area(tri);
        // Keep explicit cut faces (an actual Y=0 vertex) and back-facing
        // facets intact. A positive corner in a triangle crossing the water
        // plane must not lock both submerged endpoints of the next cell.
        if tri.iter().any(|v| v[1] == 0) || raw[1] <= 0.0 {
            for point in tri {
                normals.insert(point, None);
            }
            continue;
        }
        if tri.iter().all(|v| v[1] > 0) {
            continue;
        }
        let mut key = tri;
        key.sort_unstable();
        if !seen.insert(key) {
            continue;
        }
        for point in tri
            .into_iter()
            .filter(|&point| point[1] < 0 && interior(point))
        {
            if let Some(sum) = normals.entry(point).or_insert(Some([0.0; 3])) {
                for (value, normal) in sum.iter_mut().zip(raw) {
                    *value += normal;
                }
            }
        }
    }
    // Preserve each face's original normal at the cut and at exact tile edges,
    // then let vertex interpolation blend into the shared interior values.
    normals
        .into_iter()
        .filter_map(|(point, sum)| unit_normal(sum?).map(|normal| (point, normal)))
        .collect()
}
