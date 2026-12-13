//! CPU preparation of verified near-tile facade vertices.

use oren_mapgen::{
    chunks::ChunkId,
    facade_geometry::{FeatureKey, FeatureKind, PanelVertex},
    facade_source::OsmBuildingId,
    storage::facades::{FacadeRecord, FacadeTile},
};
use std::io;

const OFFSET_METRES: f64 = 0.004;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::map_view) enum WindowState {
    Dark,
    Dusk,
}

impl WindowState {
    pub(super) const ALL: [Self; 2] = [Self::Dark, Self::Dusk];

    pub(super) fn index(self) -> usize {
        match self {
            Self::Dark => 0,
            Self::Dusk => 1,
        }
    }

    pub(super) fn for_panel(key: &FeatureKey, row: u8, column: u32) -> Self {
        // Stable FNV-1a over the complete source identity, independent of tile and time.
        let (namespace, id) = match key.owner.source {
            OsmBuildingId::Way(id) => (0, id),
            OsmBuildingId::Relation(id) => (1, id),
        };
        let bytes = [namespace]
            .into_iter()
            .chain(id.to_le_bytes())
            .chain(key.owner.polygon.to_le_bytes())
            .chain(key.ring.to_le_bytes())
            .chain(key.wall.into_iter().flatten().flat_map(i32::to_le_bytes))
            .chain([row])
            .chain(column.to_le_bytes());
        let hash = bytes.fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        if (hash >> 32).is_multiple_of(3) {
            Self::Dusk
        } else {
            Self::Dark
        }
    }
}

#[derive(Default)]
pub(super) struct PanelMesh {
    pub(super) positions: Vec<[f32; 3]>,
    pub(super) normals: Vec<[f32; 3]>,
    pub(super) uv: Vec<[f32; 2]>,
}

pub(super) fn prepare(tile: &FacadeTile) -> io::Result<[PanelMesh; 2]> {
    let mut groups = [PanelMesh::default(), PanelMesh::default()];
    let origin = tile.id.origin_mm();
    for record in &tile.records {
        let FeatureKind::Window { row, column } = record.key.kind else {
            // The signed entrance uses a separate finish and a common offset.
            continue;
        };
        let group = &mut groups[WindowState::for_panel(&record.key, row, column).index()];
        let normal = wall_normal(record.key.wall, record.triangles)?;
        append_panel(group, origin, normal, record)?;
    }
    Ok(groups)
}

pub(super) fn prepare_entry(id: ChunkId, records: &[FacadeRecord; 2]) -> io::Result<PanelMesh> {
    let [left, right] = records;
    let normal = wall_normal(left.key.wall, left.triangles)?;
    let other = wall_normal(right.key.wall, right.triangles)?;
    if normal[0] * other[0] + normal[2] * other[2] < 0.999_999 {
        return Err(invalid("Две части входа не на одной плоскости"));
    }
    // One offset vector keeps the common edge coincident on the shallow wall bend.
    let mut group = PanelMesh::default();
    let origin = id.origin_mm();
    for record in records {
        append_panel(&mut group, origin, normal, record)?;
    }
    Ok(group)
}

fn append_panel(
    group: &mut PanelMesh,
    origin: [i64; 2],
    normal: [f64; 3],
    record: &FacadeRecord,
) -> io::Result<()> {
    let [tile_width, _] = (ChunkId { x: 1, z: 0 }).origin_mm();
    for vertex in record.triangles.into_iter().flatten() {
        let [x, y, z] = vertex.position_mm.map(i64::from);
        let [east, south] = [x - origin[0], z - origin[1]];
        if !(0..=tile_width).contains(&east) || !(0..=tile_width).contains(&south) {
            return Err(invalid("Вершина фасадной панели вне ближнего тайла"));
        }
        group.positions.push([
            (east as f64 * 0.001 + normal[0] * OFFSET_METRES) as f32,
            (y as f64 * 0.001) as f32,
            (south as f64 * 0.001 + normal[2] * OFFSET_METRES) as f32,
        ]);
        group.normals.push(normal.map(|axis| axis as f32));
        group
            .uv
            .push(vertex.uv.map(|axis| f32::from(axis) / f32::from(u16::MAX)));
    }
    Ok(())
}

fn wall_normal(wall: [[i32; 2]; 2], triangles: [[PanelVertex; 3]; 2]) -> io::Result<[f64; 3]> {
    // Orient the original full direction from the authored outward faces. Using
    // the full wall prevents sub-millimetre slope changes between clipped tiles.
    let [dx, dz] =
        std::array::from_fn(|axis| i128::from(wall[1][axis]) - i128::from(wall[0][axis]));
    let winding = triangles.map(|face| {
        let [a, b, c] = face.map(|vertex| vertex.position_mm.map(i128::from));
        let [u, v] = [b, c].map(|point| std::array::from_fn::<_, 3, _>(|i| point[i] - a[i]));
        let cross_x = u[1] * v[2] - u[2] * v[1];
        let cross_z = u[0] * v[1] - u[1] * v[0];
        (-dz * cross_x + dx * cross_z).signum()
    });
    if winding[0] == 0 || winding[0] != winding[1] {
        return Err(invalid("Неверная ориентация двух граней фасадной панели"));
    }
    let [dx, dz] = [dx as f64, dz as f64];
    let factor = winding[0] as f64 / dx.hypot(dz);
    Ok([-dz * factor, 0.0, dx * factor])
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
