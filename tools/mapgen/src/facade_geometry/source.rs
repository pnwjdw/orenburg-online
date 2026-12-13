use super::{Feature, FullWall, LayoutError, WallSide, windows_and_entries};
use crate::{chunks::PointMm, facade_source::FacadeSource, projection::HorizontalPoint};

const MAX_FEATURES_PER_FOOTPRINT: usize = 16_384;

/// Failure to adapt a retained original building footprint to facade features.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLayoutError {
    /// An original ring could not produce the same finite closed outline as the wall mesh.
    InvalidRing(u32),
    /// A specific source edge could not be used by the layout algorithm.
    Edge {
        /// Ring ordinal, zero for the outside.
        ring: u32,
        /// Original edge ordinal in that ring.
        edge: usize,
        /// Original wall layout failure.
        reason: LayoutError,
    },
    /// All original rings combined would produce too many panels for this footprint.
    TooManyFeatures,
}

/// Derive window panels from original projected walls and an explicit whole OSM level count.
///
/// Missing, fractional or out-of-range levels yield no panels. This adapter only emits
/// windows. Callers with exact entrance nodes can use [`windows_and_entries`] directly.
pub fn windows_for_source(source: &FacadeSource) -> Result<Vec<Feature>, SourceLayoutError> {
    let Some(levels) = source
        .tags
        .level_count()
        .filter(|&n| n.fract() == 0.0 && n <= f64::from(u8::MAX))
    else {
        return Ok(Vec::new());
    };
    let mut features = Vec::new();
    let rings = std::iter::once(&source.footprint.outer).chain(&source.footprint.holes);
    // The collector bounds the entire footprint before retaining it.
    for (index, ring) in rings.enumerate() {
        let index = u32::try_from(index).map_err(|_| SourceLayoutError::TooManyFeatures)?;
        let positions = wall_ring(ring).ok_or(SourceLayoutError::InvalidRing(index))?;
        let area: i128 = positions
            .windows(2)
            .map(|pair| {
                i128::from(pair[0].x) * i128::from(pair[1].z)
                    - i128::from(pair[0].z) * i128::from(pair[1].x)
            })
            .sum();
        if area == 0 {
            return Err(SourceLayoutError::InvalidRing(index));
        }
        // Same winding as meshes::walls. Opposite sides of the source rings face
        // the exterior and the courtyard, even if OSM used the same winding for both.
        let outward = if (area < 0) != (index != 0) {
            WallSide::Left
        } else {
            WallSide::Right
        };
        for (ordinal, pair) in positions
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] != pair[1])
        {
            let wall = FullWall {
                ring: index,
                original_xz_mm: [[pair[0].x, pair[0].z], [pair[1].x, pair[1].z]],
                wall_y_mm: source.wall_y_mm,
                outward,
            };
            let panels =
                windows_and_entries(source.key, wall, levels as u8, &[]).map_err(|reason| {
                    SourceLayoutError::Edge {
                        ring: index,
                        edge: ordinal,
                        reason,
                    }
                })?;
            if features.len() + panels.len() > MAX_FEATURES_PER_FOOTPRINT {
                return Err(SourceLayoutError::TooManyFeatures);
            }
            features.extend(panels);
        }
    }
    Ok(features)
}

fn wall_ring(ring: &[HorizontalPoint]) -> Option<Vec<PointMm>> {
    if ring.len() < 4 || ring.first() != ring.last() {
        return None;
    }
    ring.iter().copied().map(PointMm::from_projection).collect()
}
