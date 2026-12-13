//! Project verified original walls onto one shared, procedural panel material.

use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};
use oren_mapgen::{
    chunks::ChunkId,
    facade_geometry::{FeatureKey, FeatureKind},
    facade_source::OsmBuildingId,
    material::MapMaterial,
    storage::facades::FacadeStorage,
    tile_mesh::clip_triangle,
};
use std::{collections::BTreeMap, io};

const WINDOW_PITCH_MM: f64 = 3_000.0;
const WITNESS_TILES: [ChunkId; 3] = [
    ChunkId { x: 5, z: -27 },
    ChunkId { x: 6, z: -27 },
    ChunkId { x: 5, z: -26 },
];

struct Profile {
    way: i64,
    height_mm: [i32; 2],
    levels: u8,
}

// Five-storey blocks built in 1973 and 1978. The neutral panel
// treatment is inferred, since neither source has a building:material tag.
const SOURCE_PROFILES: [Profile; 2] = [
    Profile {
        way: 44_555_940,
        height_mm: [25_173, 41_173],
        levels: 5,
    },
    Profile {
        way: 44_555_810,
        height_mm: [25_219, 41_219],
        levels: 5,
    },
];

fn source_profile(key: FeatureKey) -> Option<&'static Profile> {
    if key.owner.polygon != 0 || key.ring != 0 {
        return None;
    }
    SOURCE_PROFILES
        .iter()
        .find(|profile| key.owner.source == OsmBuildingId::Way(profile.way))
}

#[derive(Clone, Copy)]
struct WallProjection {
    anchor: [i32; 2],
    end: [i32; 2],
    height: [i32; 2],
    longitudinal: [f64; 2],
    phase: f64,
    floor_rise: f64,
}

impl WallProjection {
    fn new(mut ends: [[i32; 2]; 2], height: [i32; 2], levels: u8, columns: u32) -> Option<Self> {
        ends.sort_unstable();
        let [anchor, end] = ends;
        let [dx, dz] = std::array::from_fn(|axis| f64::from(end[axis]) - f64::from(anchor[axis]));
        let length = dx.hypot(dz);
        let [bottom, top] = height.map(f64::from);
        if length == 0.0 || bottom >= top || levels == 0 || columns == 0 {
            return None;
        }
        // The groove at U=0 is midway between the original facade window centres.
        let first_center = (length - f64::from(columns - 1) * WINDOW_PITCH_MM) * 0.5;
        Some(Self {
            anchor,
            end,
            height,
            longitudinal: [dx / length, dz / length],
            phase: 0.5 - first_center / WINDOW_PITCH_MM,
            floor_rise: (top - bottom) / f64::from(levels),
        })
    }

    fn touches(self, id: ChunkId) -> bool {
        let origin = id.origin_mm();
        let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
        (0..2).all(|axis| {
            let low = i64::from(self.anchor[axis].min(self.end[axis]));
            let high = i64::from(self.anchor[axis].max(self.end[axis]));
            low <= origin[axis] + width && high >= origin[axis]
        })
    }

    fn clipped(self, id: ChunkId, forward: bool) -> impl Iterator<Item = TriangleKey> {
        let [a, b] = if forward {
            [self.anchor, self.end]
        } else {
            [self.end, self.anchor]
        };
        let [bottom, top] = self.height;
        let vertex = |[x, z]: [i32; 2], y: i32| [x, y, z];
        let [base_a, top_a, base_b, top_b] = [
            vertex(a, bottom),
            vertex(a, top),
            vertex(b, bottom),
            vertex(b, top),
        ];
        // The original outward winding also selects the diagonal of the base wall.
        [[base_a, top_a, top_b], [base_a, top_b, base_b]]
            .into_iter()
            .flat_map(move |face| clip_triangle(id, face))
            .map(|face| triangle_key(face.map(|point| point.map(i64::from))))
    }

    fn uv(self, [x, y, z]: [i64; 3]) -> [f32; 2] {
        let [dx, dz] =
            [x - i64::from(self.anchor[0]), z - i64::from(self.anchor[1])].map(|mm| mm as f64);
        let [u, v] = self.longitudinal;
        let along = dx * u + dz * v;
        [
            (along / WINDOW_PITCH_MM + self.phase) as f32,
            ((i64::from(self.height[1]) - y) as f64 / self.floor_rise) as f32,
        ]
    }
}

#[derive(Default)]
struct Witness {
    rows: u32,
    columns: u32,
    forward: Option<bool>,
    contradictory: bool,
}

type TriangleKey = [[i64; 3]; 3];
type ProjectionIndex = BTreeMap<TriangleKey, Option<WallProjection>>;

#[derive(Default)]
pub(in crate::map_view) struct Catalogue(BTreeMap<ChunkId, ProjectionIndex>);

impl Catalogue {
    pub(in crate::map_view) fn load(layer: Option<&FacadeStorage>) -> io::Result<Self> {
        let Some(layer) = layer else {
            return Ok(Self::default());
        };
        let mut witnesses = BTreeMap::<(i64, [[i32; 2]; 2]), Witness>::new();
        for id in WITNESS_TILES {
            let Some(tile) = layer.load_tile(id)? else {
                continue;
            };
            for record in tile.records {
                let (Some(profile), FeatureKind::Window { row, column }) =
                    (source_profile(record.key), record.key.kind)
                else {
                    continue;
                };
                if row >= profile.levels || !window_matches_height(profile, row, &record.triangles)
                {
                    continue;
                }
                let witness = witnesses.entry((profile.way, record.key.wall)).or_default();
                witness.rows |= 1 << row;
                witness.columns = witness.columns.max(column.saturating_add(1));
                let [a, b, _] = record.triangles[0];
                // Right-outward panels have their upper corner second. This is
                // the direction used by the generator before clipping the wall.
                let forward = b.position_mm[1] > a.position_mm[1];
                if witness
                    .forward
                    .replace(forward)
                    .is_some_and(|old| old != forward)
                {
                    witness.contradictory = true;
                }
            }
        }
        let mut result = Self::default();
        for profile in &SOURCE_PROFILES {
            let required_rows = (1 << profile.levels) - 1;
            let walls: Vec<_> = witnesses
                .iter()
                .filter(|((way, _), witness)| {
                    *way == profile.way && witness.rows == required_rows && !witness.contradictory
                })
                .filter_map(|((_, ends), witness)| {
                    let wall = WallProjection::new(
                        *ends,
                        profile.height_mm,
                        profile.levels,
                        witness.columns,
                    )?;
                    Some((wall, witness.forward?))
                })
                .collect();
            // The two original buildings have four sides each. A missing witness
            // leaves a building in its ordinary material as a whole.
            if walls.len() != 4 {
                continue;
            }
            for (wall, forward) in walls {
                for id in WITNESS_TILES.into_iter().filter(|&id| wall.touches(id)) {
                    result.register(id, wall, forward);
                }
            }
        }
        Ok(result)
    }

    fn register(&mut self, id: ChunkId, wall: WallProjection, forward: bool) {
        let candidates = self.0.entry(id).or_default();
        for face in wall.clipped(id, forward) {
            candidates
                .entry(face)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(wall));
        }
    }

    pub(in crate::map_view) fn take(
        &self,
        id: ChunkId,
        parts: &mut Vec<(MapMaterial, Mesh)>,
    ) -> Option<Mesh> {
        let bases = self.0.get(&id)?;
        let wall_index = parts
            .iter()
            .position(|(kind, _)| *kind == MapMaterial::BuildingWall)?;
        let (mesh, rest) = split(&parts[wall_index].1, id, bases)?;
        if rest.is_empty() {
            parts.remove(wall_index);
        } else {
            parts[wall_index].1.insert_indices(Indices::U32(rest));
        }
        Some(mesh)
    }
}

fn window_matches_height(
    profile: &Profile,
    row: u8,
    triangles: &[[oren_mapgen::facade_geometry::PanelVertex; 3]; 2],
) -> bool {
    let [bottom, top] = profile.height_mm.map(i64::from);
    let at = |tenths| {
        bottom + (top - bottom) * (10 * i64::from(row) + tenths) / (10 * i64::from(profile.levels))
    };
    let (sill, head) = (at(4), at(8));
    let y = |vertex: &oren_mapgen::facade_geometry::PanelVertex| i64::from(vertex.position_mm[1]);
    let actual = triangles.iter().flatten();
    actual.clone().map(y).min() == Some(sill) && actual.map(y).max() == Some(head)
}

fn world_mm(id: ChunkId, local: [f32; 3]) -> [i64; 3] {
    let [ox, oz] = id.origin_mm();
    let [x, y, z] = local.map(|metres| (f64::from(metres) * 1000.0).round() as i64);
    [ox + x, y, oz + z]
}

fn triangle_key(mut points: TriangleKey) -> TriangleKey {
    points.sort_unstable();
    points
}

fn split(wall: &Mesh, id: ChunkId, bases: &ProjectionIndex) -> Option<(Mesh, Vec<u32>)> {
    let VertexAttributeValues::Float32x3(positions) = wall.attribute(Mesh::ATTRIBUTE_POSITION)?
    else {
        return None;
    };
    let VertexAttributeValues::Float32x3(normals) = wall.attribute(Mesh::ATTRIBUTE_NORMAL)? else {
        return None;
    };
    let Indices::U32(indices) = wall.indices()? else {
        return None;
    };
    let mut rest = Vec::new();
    let mut pos = Vec::new();
    let mut normal = Vec::new();
    let mut uv = Vec::new();
    for face in indices.as_chunks::<3>().0 {
        let [a, b, c] = face.map(|index| index as usize);
        let points = [*positions.get(a)?, *positions.get(b)?, *positions.get(c)?];
        let world = points.map(|point| world_mm(id, point));
        if let Some(Some(basis)) = bases.get(&triangle_key(world)) {
            pos.extend(points);
            normal.extend([*normals.get(a)?, *normals.get(b)?, *normals.get(c)?]);
            uv.extend(world.map(|point| basis.uv(point)));
        } else {
            rest.extend_from_slice(face);
        }
    }
    if pos.is_empty() {
        return None;
    }
    Some((
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normal)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv),
        rest,
    ))
}
