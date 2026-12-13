//! Cartographic styles tied to the exact edge order in a published overview.

use serde::{Deserialize, Serialize};

/// Supplemental map layer. Road coordinates come exclusively from overview.bin.
#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CityLines {
    /// Schema revision.
    pub version: u16,
    /// SHA-256 of the PBF used to classify roads and locate rivers.
    pub source_sha256: String,
    /// SHA-256 of the whole overview including its map index fingerprint.
    pub overview_sha256: String,
    /// Continuous runs in OSM order. Signed one-based indices select the
    /// corresponding overview edge and reverse its direction when negative.
    pub roads: Vec<(Class, Surface, Vec<i32>)>,
    /// Watercourse class, cartographic width in metres and projected XZ coordinates.
    pub water: Vec<(Water, f32, Vec<[f32; 2]>)>,
}

/// Common read/write limit for the supplemental layer.
pub const LIMIT: usize = 16 * 1024 * 1024;

/// Increasing order of road importance.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Footpaths, pedestrian streets, cycle paths and steps.
    Path,
    /// Private access roads, yard drives, tracks and parking aisles.
    Service,
    /// Ordinary residential streets.
    Street,
    /// Tertiary through roads and their ramps.
    Collector,
    /// Primary and secondary through roads and their ramps.
    Arterial,
}

/// Surface variants retained for the HUD.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Surface {
    /// Regular hard surface or no recorded surface.
    Standard,
    /// Stone paving.
    Paving,
    /// Unsealed surfaces.
    Ground,
}

/// Primary and secondary water courses.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Water {
    /// Named major river or other river.
    River,
    /// Secondary channel or stream.
    Stream,
}
