//! Continuous raster coverage from original OSM ground polygons and their holes.

use super::{Cover, green_polygons};
use crate::{
    areas::Polygon,
    chunks::{CHUNK_MM, ChunkId},
    extract::CityExtract,
    projection::HorizontalPoint,
};
use rstar::AABB;

/// Spacing of the world-aligned texel centres in metres.
pub const SAMPLE_METRES: usize = 2;

/// One 256 m tile and one texel of matching overlap at each end.
pub const MASK_EDGE: usize = (CHUNK_MM as usize / 1000) / SAMPLE_METRES + 2;

const SOURCE_EDGE: usize = MASK_EDGE + 2;

/// The raster to be consumed by an offline texture or a future material bake.
///
/// Rows increase with map Z. A tile's two terminal samples are available
/// byte-for-byte at the neighbouring tile so filtered weights share a border.
#[derive(Debug, PartialEq, Eq)]
pub enum Mask {
    /// Constant grass coverage throughout the tile and its sample overlap.
    Uniform(u8),
    /// MASK_EDGE squared row-major grass weights from 0 to 255.
    Mixed(Box<[u8]>),
}

/// OSM polygons selected by the exact same rules as the published map tags.
pub struct GroundCover {
    polygons: Cover,
}

impl GroundCover {
    /// Index the sealed source extract without altering map tiles or collisions.
    pub fn from_city(city: &CityExtract) -> Self {
        Self {
            polygons: Cover::new(green_polygons(city)),
        }
    }

    /// Sample globally aligned coverage independent of the geometry LOD.
    pub fn sample(&self, id: ChunkId) -> Mask {
        let origin = id.origin_mm().map(|coordinate| coordinate as f64 / 1000.0);
        let first = sample_point(origin, 0, 0);
        let last = sample_point(origin, SOURCE_EDGE - 1, SOURCE_EDGE - 1);
        let bounds = AABB::from_corners([first.x_m, first.z_m], [last.x_m, last.z_m]);
        let candidates: Vec<&Polygon> = self
            .polygons
            .0
            .locate_in_envelope_intersecting(bounds)
            .map(|area| &area.data)
            .collect();
        if candidates.is_empty() {
            return Mask::Uniform(0);
        }

        let mut source = Vec::with_capacity(SOURCE_EDGE * SOURCE_EDGE);
        for z in 0..SOURCE_EDGE {
            for x in 0..SOURCE_EDGE {
                let point = sample_point(origin, x, z);
                // Take the union before smoothing. Shared or overlapping
                // polygons must not lower coverage on internal boundaries.
                source.push(u16::from(
                    candidates.iter().any(|area| area.contains(point)),
                ));
            }
        }
        if source.iter().all(|&value| value == source[0]) {
            return Mask::Uniform((source[0] * 255) as u8);
        }

        let mut mask = Vec::with_capacity(MASK_EDGE * MASK_EDGE);
        for z in 0..MASK_EDGE {
            for x in 0..MASK_EDGE {
                let row = |dz| {
                    let first = z * SOURCE_EDGE + dz * SOURCE_EDGE + x;
                    source[first] + 2 * source[first + 1] + source[first + 2]
                };
                let sum = row(0) + 2 * row(1) + row(2);
                mask.push(((sum * 255 + 8) / 16) as u8);
            }
        }
        Mask::Mixed(mask.into_boxed_slice())
    }
}

fn sample_point(origin: [f64; 2], x: usize, z: usize) -> HorizontalPoint {
    // The first source texel is two cells before the tile. Filtering removes
    // the outer source border and retains one texel beyond each tile edge.
    let coordinate = |world, index| world + (index as f64 - 1.5) * SAMPLE_METRES as f64;
    HorizontalPoint {
        x_m: coordinate(origin[0], x),
        z_m: coordinate(origin[1], z),
    }
}
