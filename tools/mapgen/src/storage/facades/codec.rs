use super::{FacadeRecord, FacadeTile, MAX_RECORDS, VERSION, invalid};
use crate::{
    chunks::{CHUNK_MM, ChunkId},
    facade_geometry::{FeatureKey, FeatureKind, PanelVertex},
    facade_source::{FacadeKey, OsmBuildingId},
};
use std::io;

const MAGIC: &[u8; 8] = b"ORENFCD\0";
pub(super) const HEADER: usize = 8 + 2 + 4 + 4 + 4;
const KEY: usize = 1 + 8 + 4 + 4 + 16 + 1 + 8;
pub(super) const RECORD: usize = KEY + 6 * (3 * 4 + 2 * 2);
pub(super) const MAX_TILE_BYTES: u64 = (HEADER + MAX_RECORDS * RECORD) as u64;

pub(super) fn valid_size(length: u64) -> bool {
    ((HEADER + RECORD) as u64..=MAX_TILE_BYTES).contains(&length)
        && (length - HEADER as u64).is_multiple_of(RECORD as u64)
}

pub(super) fn validate_order(records: &[FacadeRecord]) -> io::Result<()> {
    if records.windows(2).any(|pair| pair[0].key >= pair[1].key) {
        return Err(invalid("Нарушен порядок или повторена фасадная панель"));
    }
    Ok(())
}

pub(super) fn encode(tile: &FacadeTile) -> io::Result<Vec<u8>> {
    let count = tile.records.len();
    if !(1..=MAX_RECORDS).contains(&count) {
        return Err(invalid("Недопустимое количество фасадных панелей"));
    }
    validate_order(&tile.records)?;
    let mut bytes = Vec::with_capacity(HEADER + count * RECORD);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&tile.id.x.to_le_bytes());
    bytes.extend_from_slice(&tile.id.z.to_le_bytes());
    bytes.extend_from_slice(&(count as u32).to_le_bytes());
    let origin = tile.id.origin_mm();
    for record in &tile.records {
        write_key(&mut bytes, record.key)?;
        for &face in &record.triangles {
            validate_triangle(face)?;
            for vertex in face {
                let [x, y, z] = vertex.position_mm;
                let local = [local(x, origin[0])?, y, local(z, origin[1])?];
                for coord in local {
                    bytes.extend_from_slice(&coord.to_le_bytes());
                }
                for coord in vertex.uv {
                    bytes.extend_from_slice(&coord.to_le_bytes());
                }
            }
        }
    }
    Ok(bytes)
}

pub(super) fn decode(expected: ChunkId, mut bytes: &[u8]) -> io::Result<FacadeTile> {
    let length = bytes.len();
    if !valid_size(length as u64)
        || &take::<8>(&mut bytes)? != MAGIC
        || u16::from_le_bytes(take(&mut bytes)?) != VERSION
    {
        return Err(invalid("Неверный размер или заголовок фасадных панелей"));
    }
    let id = ChunkId {
        x: i32::from_le_bytes(take(&mut bytes)?),
        z: i32::from_le_bytes(take(&mut bytes)?),
    };
    let count = u32::from_le_bytes(take(&mut bytes)?) as usize;
    if id != expected || !(1..=MAX_RECORDS).contains(&count) || length != HEADER + count * RECORD {
        return Err(invalid("Неверный тайл либо количество фасадных панелей"));
    }
    let origin = id.origin_mm();
    let mut records = Vec::with_capacity(count);
    let zero = PanelVertex {
        position_mm: [0; 3],
        uv: [0; 2],
    };
    for _ in 0..count {
        let key = read_key(&mut bytes)?;
        let mut triangles = [[zero; 3]; 2];
        for face in &mut triangles {
            for vertex in face.iter_mut() {
                let x = i32::from_le_bytes(take(&mut bytes)?);
                let y = i32::from_le_bytes(take(&mut bytes)?);
                let z = i32::from_le_bytes(take(&mut bytes)?);
                vertex.position_mm = [global(x, origin[0])?, y, global(z, origin[1])?];
                vertex.uv = [
                    u16::from_le_bytes(take(&mut bytes)?),
                    u16::from_le_bytes(take(&mut bytes)?),
                ];
            }
            validate_triangle(*face)?;
        }
        records.push(FacadeRecord { key, triangles });
    }
    validate_order(&records)?;
    Ok(FacadeTile { id, records })
}

fn write_key(out: &mut Vec<u8>, key: FeatureKey) -> io::Result<()> {
    let (namespace, source) = match key.owner.source {
        OsmBuildingId::Way(id) => (0, id),
        OsmBuildingId::Relation(id) => (1, id),
    };
    let (kind, parameter) = match key.kind {
        FeatureKind::Window { row, column } => (0, (i64::from(column) << 8) | i64::from(row)),
        FeatureKind::Entry { node_id } => (1, node_id),
    };
    if source <= 0 || key.wall[0] >= key.wall[1] || (kind == 1 && parameter <= 0) {
        return Err(invalid("Неверный исходный ключ фасадной панели"));
    }
    out.push(namespace);
    out.extend_from_slice(&source.to_le_bytes());
    out.extend_from_slice(&key.owner.polygon.to_le_bytes());
    out.extend_from_slice(&key.ring.to_le_bytes());
    for coord in key.wall.into_iter().flatten() {
        out.extend_from_slice(&coord.to_le_bytes());
    }
    out.push(kind);
    out.extend_from_slice(&parameter.to_le_bytes());
    Ok(())
}

fn read_key(bytes: &mut &[u8]) -> io::Result<FeatureKey> {
    let bad = || invalid("Неверный исходный ключ фасадной панели");
    let [namespace] = take(bytes)?;
    let source = i64::from_le_bytes(take(bytes)?);
    if source <= 0 {
        return Err(bad());
    }
    let source = match namespace {
        0 => OsmBuildingId::Way(source),
        1 => OsmBuildingId::Relation(source),
        _ => return Err(bad()),
    };
    let polygon = u32::from_le_bytes(take(bytes)?);
    let ring = u32::from_le_bytes(take(bytes)?);
    let mut wall = [[0; 2]; 2];
    for coord in wall.iter_mut().flatten() {
        *coord = i32::from_le_bytes(take(bytes)?);
    }
    if wall[0] >= wall[1] {
        return Err(bad());
    }
    let [kind] = take(bytes)?;
    let n = i64::from_le_bytes(take(bytes)?);
    let kind = match kind {
        0 if n >= 0 => FeatureKind::Window {
            row: n as u8,
            column: u32::try_from(n >> 8).map_err(|_| bad())?,
        },
        1 if n > 0 => FeatureKind::Entry { node_id: n },
        _ => return Err(bad()),
    };
    Ok(FeatureKey {
        owner: FacadeKey { source, polygon },
        ring,
        wall,
        kind,
    })
}

fn take<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let (value, rest) = input
        .split_first_chunk()
        .ok_or_else(|| invalid("Оборван фасадный тайл"))?;
    *input = rest;
    Ok(*value)
}

fn local(coord: i32, origin: i64) -> io::Result<i32> {
    let offset = i64::from(coord) - origin;
    if !(0..=CHUNK_MM).contains(&offset) {
        return Err(invalid("Фасадная вершина вне тайла"));
    }
    Ok(offset as i32)
}

fn global(coord: i32, origin: i64) -> io::Result<i32> {
    if !(0..=CHUNK_MM).contains(&i64::from(coord)) {
        return Err(invalid("Фасадная вершина вне тайла"));
    }
    i32::try_from(origin + i64::from(coord))
        .map_err(|_| invalid("Фасадная вершина вне мировой сетки"))
}

fn validate_triangle(face: [PanelVertex; 3]) -> io::Result<()> {
    let [a, b, c] = face.map(|vertex| vertex.position_mm.map(i128::from));
    let [u, v] = [b, c].map(|point| std::array::from_fn::<_, 3, _>(|i| point[i] - a[i]));
    if (0..3).all(|i| u[i] * v[(i + 1) % 3] == v[i] * u[(i + 1) % 3]) {
        return Err(invalid("Вырожденная фасадная грань"));
    }
    Ok(())
}
