//! Versioned binary storage shared by map generation and the future chunk loader.

use crate::{
    chunks::{CHUNK_MM, ChunkId},
    tile_mesh::WorldVertex,
};
use std::io;

pub mod passage_finish;
mod tree_support;
mod urban_trees;
pub use urban_trees::{MAX_URBAN_TREES, UrbanTree, urban_trees};

/// A public transport stop from a verified OpenStreetMap placement.
pub const BUS_STOP_OSM: u16 = 4;
pub use tree_support::{
    dry_roadside_support, dry_roadside_support_with_neighbours, dry_tree_support,
};

/// A tree at an exact individual OSM node.
pub const TREE_OSM: u16 = 9;
/// A generated tree sourced from the extent of a mapped woodland relation.
pub const TREE_WOODLAND: u16 = 11;
/// The source of the first procedurally vegetated woodland.
pub const ZAAURALNAYA_GROVE_OSM_RELATION: i64 = 13_258_112;

const MAGIC: &[u8; 8] = b"ORENMAP\0";
const VERSION: u16 = 1;
const TRIANGLE_BYTES: usize = 38;

/// Geometry for one material. Positions use tile-local X/Z and world Y.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facet {
    /// Stable material-table identifier.
    pub material: u16,
    /// Three vertices in shared millimetre units.
    pub triangle: [WorldVertex; 3],
}

/// A lamp with an exact original OSM node.
pub const STREET_LAMP_OSM: u16 = 3;
/// A lamp placed by the street-spacing rule with no OSM node identifier.
pub const STREET_LAMP_FALLBACK: u16 = 10;

/// A placement for runtime objects and map symbols.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// Source node, way or relation ID, or zero for a fallback lamp.
    pub osm_id: i64,
    /// Stable placement-table identifier.
    pub kind: u16,
    /// Position in shared millimetre units.
    pub point: WorldVertex,
}

/// A versioned record for one 256-metre tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    /// Tile coordinates in the world.
    pub id: ChunkId,
    /// Three geometry levels, closest to farthest.
    pub lods: [Vec<Facet>; 3],
    /// Physical triangle mesh.
    pub collision: Vec<[WorldVertex; 3]>,
    /// Individual instance and symbol placements.
    pub objects: Vec<Placement>,
    /// Local X/Z pairs for the minimap, in original order.
    pub minimap_lines: Vec<[[i32; 2]; 2]>,
}

/// Encode exact fields without layout padding or platform-dependent ordering.
pub fn encode(tile: &Tile) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.extend(MAGIC);
    bytes.extend(VERSION.to_le_bytes());
    bytes.extend(tile.id.x.to_le_bytes());
    bytes.extend(tile.id.z.to_le_bytes());
    for facets in &tile.lods {
        count(&mut bytes, facets.len())?;
        for facet in facets {
            bytes.extend(facet.material.to_le_bytes());
            for vertex in facet.triangle {
                position(&mut bytes, vertex)?;
            }
        }
    }
    count(&mut bytes, tile.collision.len())?;
    for surface in &tile.collision {
        for &vertex in surface {
            position(&mut bytes, vertex)?;
        }
    }
    count(&mut bytes, tile.objects.len())?;
    for item in &tile.objects {
        bytes.extend(item.osm_id.to_le_bytes());
        bytes.extend(item.kind.to_le_bytes());
        position(&mut bytes, item.point)?;
    }
    count(&mut bytes, tile.minimap_lines.len())?;
    for edge in &tile.minimap_lines {
        for point in edge {
            require_local(*point)?;
            for axis in point {
                bytes.extend(axis.to_le_bytes());
            }
        }
    }
    Ok(bytes)
}

/// Decode a complete tile, validating sections before allocations or geometry use.
pub fn decode(mut input: &[u8]) -> io::Result<Tile> {
    if &fixed::<8>(&mut input)? != MAGIC {
        return Err(error("Неизвестная сигнатура чанка"));
    }
    if u16::from_le_bytes(fixed(&mut input)?) != VERSION {
        return Err(error("Неподдерживаемая версия чанка"));
    }
    let id = ChunkId {
        x: coordinate(&mut input)?,
        z: coordinate(&mut input)?,
    };
    let mut lods = [Vec::new(), Vec::new(), Vec::new()];
    for facets in &mut lods {
        let count = read_count(&mut input, TRIANGLE_BYTES)?;
        facets.reserve(count);
        for _ in 0..count {
            let material = u16::from_le_bytes(fixed(&mut input)?);
            let triangle = triangle(&mut input)?;
            facets.push(Facet { material, triangle });
        }
    }
    let count = read_count(&mut input, 36)?;
    let collision = (0..count)
        .map(|_| triangle(&mut input))
        .collect::<io::Result<Vec<_>>>()?;
    let count = read_count(&mut input, 22)?;
    let mut objects = Vec::with_capacity(count);
    for _ in 0..count {
        let osm_id = i64::from_le_bytes(fixed(&mut input)?);
        let kind = u16::from_le_bytes(fixed(&mut input)?);
        let point = read_position(&mut input)?;
        objects.push(Placement {
            osm_id,
            kind,
            point,
        });
    }
    let count = read_count(&mut input, 16)?;
    let mut minimap_lines = Vec::with_capacity(count);
    for _ in 0..count {
        let a = [coordinate(&mut input)?, coordinate(&mut input)?];
        let b = [coordinate(&mut input)?, coordinate(&mut input)?];
        require_local(a)?;
        require_local(b)?;
        minimap_lines.push([a, b]);
    }
    if !input.is_empty() {
        return Err(error("Лишние данные после чанка"));
    }
    Ok(Tile {
        id,
        lods,
        collision,
        objects,
        minimap_lines,
    })
}

fn count(bytes: &mut Vec<u8>, count: usize) -> io::Result<()> {
    bytes.extend(
        u32::try_from(count)
            .map_err(|_| error("Переполнена секция чанка"))?
            .to_le_bytes(),
    );
    Ok(())
}

fn read_count(bytes: &mut &[u8], unit: usize) -> io::Result<usize> {
    let count = u32::from_le_bytes(fixed(bytes)?) as usize;
    if count > bytes.len() / unit {
        return Err(error("Обрезана секция чанка"));
    }
    Ok(count)
}

fn position(bytes: &mut Vec<u8>, vertex: WorldVertex) -> io::Result<()> {
    require_local([vertex[0], vertex[2]])?;
    for axis in vertex {
        bytes.extend(axis.to_le_bytes());
    }
    Ok(())
}

fn read_position(bytes: &mut &[u8]) -> io::Result<WorldVertex> {
    let vertex = [coordinate(bytes)?, coordinate(bytes)?, coordinate(bytes)?];
    require_local([vertex[0], vertex[2]])?;
    Ok(vertex)
}

fn triangle(bytes: &mut &[u8]) -> io::Result<[WorldVertex; 3]> {
    Ok([
        read_position(bytes)?,
        read_position(bytes)?,
        read_position(bytes)?,
    ])
}

fn require_local(position: [i32; 2]) -> io::Result<()> {
    if !position
        .into_iter()
        .all(|axis| (0..=CHUNK_MM).contains(&i64::from(axis)))
    {
        return Err(error("Вершина вышла за пределы чанка"));
    }
    Ok(())
}

fn coordinate(bytes: &mut &[u8]) -> io::Result<i32> {
    Ok(i32::from_le_bytes(fixed(bytes)?))
}

fn fixed<const N: usize>(bytes: &mut &[u8]) -> io::Result<[u8; N]> {
    let (fixed, rest) = bytes
        .split_at_checked(N)
        .ok_or_else(|| error("Обрезаны данные чанка"))?;
    *bytes = rest;
    fixed
        .try_into()
        .map_err(|_| error("Некорректный размер поля чанка"))
}

fn error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
