//! Stable material identifiers shared by the binary tile, game and map preview.

/// Render alias for the original pedestrian stones on the measured Soviet Street ways.
///
/// The visual tile reader preserves this raw code. Physical consumers resolve it to
/// the same road class as before, including traction and contact reports.
pub const PAVING_STONES_ROAD: u16 = 0x0103;

/// Material used by a triangle in a version 1 map tile.
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMaterial {
    /// Terrain and the bed of water bodies.
    Terrain = 1,
    /// Water surface at the common datum, zero metres.
    Water = 2,
    /// Drivable lanes and paths.
    Road = 3,
    /// Raised pavement beside a road.
    Sidewalk = 4,
    /// Building facade.
    BuildingWall = 5,
    /// Building roof.
    BuildingRoof = 6,
    /// Railway track surface.
    Rail = 7,
    /// Vegetated ground.
    Green = 8,
    /// Painted road lines.
    RoadMarking = 9,
}

impl TryFrom<u16> for MapMaterial {
    type Error = u16;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Terrain),
            2 => Ok(Self::Water),
            3 | PAVING_STONES_ROAD => Ok(Self::Road),
            4 => Ok(Self::Sidewalk),
            5 => Ok(Self::BuildingWall),
            6 => Ok(Self::BuildingRoof),
            7 => Ok(Self::Rail),
            8 => Ok(Self::Green),
            9 => Ok(Self::RoadMarking),
            _ => Err(value),
        }
    }
}
