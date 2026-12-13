//! Window and tagged entrance panels on original, unsplit building walls.

use crate::chunks::{CHUNK_MM, ChunkId};
use crate::facade_source::FacadeKey;
use crate::tile_mesh::WorldVertex;
use std::{cmp::Ordering, collections::BTreeSet};

mod source;

pub use source::{SourceLayoutError, windows_for_source};

const WINDOW_WIDTH: f64 = 1_500.0;
const WINDOW_PITCH: f64 = 3_000.0;
const CORNER_CLEARANCE: f64 = 650.0;
const MAX_FEATURES: usize = 4_096;
const UV_MAX: u16 = u16::MAX;

/// The outward half-plane relative to the original edge direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallSide {
    /// Positive XZ-plane cross product of wall direction with its outward normal.
    Left,
    /// Negative XZ-plane cross product of wall direction with its outward normal.
    Right,
}

impl WallSide {
    fn reversed(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// A complete original wall edge in global map millimetres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FullWall {
    /// Ring zero is the outer wall. Higher numbers identify courtyard rings.
    pub ring: u32,
    /// Endpoints in original edge order, with each point stored as X/Z.
    pub original_xz_mm: [[i32; 2]; 2],
    /// Existing lower and upper wall heights [bottom, top].
    pub wall_y_mm: [i32; 2],
    /// Which side faces out relative to the ordered endpoints.
    pub outward: WallSide,
}

/// Exact position of an input entrance node and the requested panel dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaggedEntry {
    /// Original OSM node identifier.
    pub node_id: i64,
    /// Authoritative projected entrance position in global X/Z millimetres.
    pub position_xz_mm: [i32; 2],
    /// Width and height in millimetres selected for the panel.
    pub size_mm: [u16; 2],
}

/// A single architectural feature on an original wall.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeatureKind {
    /// A procedural opening placed using the tagged level count.
    Window {
        /// Zero-based floor from the bottom of the building.
        row: u8,
        /// Column from the canonical first endpoint of the entire wall.
        column: u32,
    },
    /// An opening at an input entrance node.
    Entry {
        /// Source node that owns the entrance position.
        node_id: i64,
    },
}

/// Tile-independent identity of a window or an entrance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FeatureKey {
    /// Building record that owns this feature.
    pub owner: FacadeKey,
    /// Ring of the building polygon that owns this feature.
    pub ring: u32,
    /// Complete canonical original wall, including both full global X/Z endpoints.
    pub wall: [[i32; 2]; 2],
    /// Address of this feature in the original owner's wall.
    pub kind: FeatureKind,
}

/// One finished render-panel rectangle on a complete wall.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feature {
    /// Identity shared by every rendered fragment of this panel.
    pub key: FeatureKey,
    span: [[i32; 2]; 2],
    height: [i32; 2],
    outward: WallSide,
}

/// Vertex of an outward-facing façade detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PanelVertex {
    /// Global millimetres in mapgen XYZ order.
    pub position_mm: WorldVertex,
    /// UV over the unsplit panel in the inclusive range 0..=65535.
    pub uv: [u16; 2],
}

/// Geometric input errors. Callers can report them with the original way/edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// Edge length or vertical range is zero or invalid.
    EmptyWall,
    /// A positive number of complete floors cannot fit in the given wall.
    InvalidLevels,
    /// An entrance does not fit the exact original wall or its height.
    InvalidEntry(i64),
    /// An entrance overlaps another entrance, or reuses its node identifier.
    DuplicateEntry(i64),
    /// The wall would allocate too many panels.
    TooManyFeatures,
}

#[derive(Clone, Copy)]
struct Panel {
    start: f64,
    end: f64,
    height: [i32; 2],
}

impl Panel {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end
            && self.end > other.start
            && self.height[0] < other.height[1]
            && self.height[1] > other.height[0]
    }
}

struct Basis {
    wall: FullWall,
    length: f64,
    along: [f64; 2],
}

impl Basis {
    fn new(mut wall: FullWall) -> Result<Self, LayoutError> {
        if wall.original_xz_mm[0] > wall.original_xz_mm[1] {
            wall.original_xz_mm.swap(0, 1);
            wall.outward = wall.outward.reversed();
        }
        let [a, b] = wall.original_xz_mm;
        let dx = f64::from(b[0]) - f64::from(a[0]);
        let dz = f64::from(b[1]) - f64::from(a[1]);
        let length = dx.hypot(dz);
        if length == 0.0 || wall.wall_y_mm[0] >= wall.wall_y_mm[1] {
            return Err(LayoutError::EmptyWall);
        }
        Ok(Self {
            wall,
            length,
            along: [dx / length, dz / length],
        })
    }

    fn point(&self, distance: f64) -> [i32; 2] {
        let start = self.wall.original_xz_mm[0];
        std::array::from_fn(|i| (f64::from(start[i]) + distance * self.along[i]).round() as i32)
    }

    fn entry(&self, entry: TaggedEntry) -> Result<Panel, LayoutError> {
        let invalid = LayoutError::InvalidEntry(entry.node_id);
        let origin = self.wall.original_xz_mm[0];
        let [dx, dz] =
            std::array::from_fn(|i| f64::from(entry.position_xz_mm[i]) - f64::from(origin[i]));
        let [ax, az] = self.along;
        let distance = dx * ax + dz * az;
        let half_width = f64::from(entry.size_mm[0]) * 0.5;
        let start = distance - half_width;
        let end = distance + half_width;
        let bottom = self.wall.wall_y_mm[0];
        let top = bottom
            .checked_add(i32::from(entry.size_mm[1]))
            .ok_or(invalid)?;
        // A projected source node and both endpoints have independently been rounded to mm.
        if (ax * dz - az * dx).abs() > 1.5
            || start < 0.0
            || end > self.length
            || half_width < 0.5
            || top <= bottom
            || top > self.wall.wall_y_mm[1]
        {
            return Err(invalid);
        }
        Ok(Panel {
            start,
            end,
            height: [bottom, top],
        })
    }

    fn feature(&self, owner: FacadeKey, kind: FeatureKind, panel: Panel) -> Feature {
        Feature {
            key: FeatureKey {
                owner,
                ring: self.wall.ring,
                wall: self.wall.original_xz_mm,
                kind,
            },
            span: [self.point(panel.start), self.point(panel.end)],
            height: panel.height,
            outward: self.wall.outward,
        }
    }
}

/// Lay out windows from a complete wall once, then add any explicitly located entrances.
///
/// The window dimensions are procedural. Wall position, height, outward side and the
/// supplied floor count are authoritative. No wall material or entrance position is inferred.
pub fn windows_and_entries(
    owner: FacadeKey,
    wall: FullWall,
    levels: u8,
    tagged_entries: &[TaggedEntry],
) -> Result<Vec<Feature>, LayoutError> {
    let basis = Basis::new(wall)?;
    let [bottom, top] = wall.wall_y_mm.map(i64::from);
    let span = top - bottom;
    if levels == 0 || span < 10 * i64::from(levels) {
        return Err(LayoutError::InvalidLevels);
    }
    let usable = basis.length - 2.0 * CORNER_CLEARANCE - WINDOW_WIDTH;
    let columns = if usable < 0.0 {
        0
    } else {
        (usable / WINDOW_PITCH) as usize + 1
    };
    let capacity = columns * usize::from(levels);
    if capacity.saturating_add(tagged_entries.len()) > MAX_FEATURES {
        return Err(LayoutError::TooManyFeatures);
    }

    let mut entry_nodes = BTreeSet::new();
    let mut entries = Vec::<(i64, Panel)>::new();
    for entry in tagged_entries {
        let panel = basis.entry(*entry)?;
        if !entry_nodes.insert(entry.node_id)
            || entries.iter().any(|&(_, other)| panel.overlaps(other))
        {
            return Err(LayoutError::DuplicateEntry(entry.node_id));
        }
        entries.push((entry.node_id, panel));
    }
    entries.sort_unstable_by_key(|&(node_id, _)| node_id);

    // Symmetric margins are determined once for the entire wall, even if it spans tiles.
    let first_center = (basis.length - columns.saturating_sub(1) as f64 * WINDOW_PITCH) * 0.5;
    let floor_y = |row: u8, tenths: i64| {
        (bottom + span * (i64::from(row) * 10 + tenths) / (i64::from(levels) * 10)) as i32
    };
    let mut result = Vec::with_capacity(capacity + entries.len());
    for row in 0..levels {
        let height = [floor_y(row, 4), floor_y(row, 8)];
        for column in 0..columns {
            let center = first_center + column as f64 * WINDOW_PITCH;
            let panel = Panel {
                start: center - WINDOW_WIDTH * 0.5,
                end: center + WINDOW_WIDTH * 0.5,
                height,
            };
            if entries.iter().all(|&(_, entry)| !panel.overlaps(entry)) {
                let kind = FeatureKind::Window {
                    row,
                    column: column as u32,
                };
                result.push(basis.feature(owner, kind, panel));
            }
        }
    }
    result.extend(
        entries
            .into_iter()
            .map(|(node_id, panel)| basis.feature(owner, FeatureKind::Entry { node_id }, panel)),
    );
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fraction {
    n: i64,
    d: i64,
}

impl Fraction {
    const ZERO: Self = Self { n: 0, d: 1 };
    const ONE: Self = Self { n: 1, d: 1 };

    fn new(n: i64, d: i64) -> Self {
        if d < 0 {
            Self { n: -n, d: -d }
        } else {
            Self { n, d }
        }
    }

    fn compare(self, other: Self) -> Ordering {
        let lhs = i128::from(self.n) * i128::from(other.d);
        let rhs = i128::from(other.n) * i128::from(self.d);
        lhs.cmp(&rhs)
    }

    fn interpolate(self, a: i32, b: i32) -> i32 {
        let n = i128::from(a) * i128::from(self.d)
            + i128::from(i64::from(b) - i64::from(a)) * i128::from(self.n);
        let d = i128::from(self.d);
        // Round the same rational from either side, including negative world positions.
        ((n + n.signum() * (d / 2)) / d) as i32
    }
}

impl Feature {
    fn clip_span(&self, tile: ChunkId) -> Option<[Fraction; 2]> {
        let low = tile.origin_mm();
        let [a, b] = self.span.map(|point| point.map(i64::from));
        let (mut start, mut end) = (Fraction::ZERO, Fraction::ONE);
        for i in 0..2 {
            let high = low[i] + CHUNK_MM;
            let delta = b[i] - a[i];
            if delta == 0 {
                // A wall exactly on a tile boundary belongs to one half-open tile.
                if !(low[i]..high).contains(&a[i]) {
                    return None;
                }
                continue;
            }
            let mut near = Fraction::new(low[i] - a[i], delta);
            let mut far = Fraction::new(high - a[i], delta);
            if near.compare(far).is_gt() {
                std::mem::swap(&mut near, &mut far);
            }
            if start.compare(near).is_lt() {
                start = near;
            }
            if end.compare(far).is_gt() {
                end = far;
            }
        }
        start.compare(end).is_lt().then_some([start, end])
    }

    /// Clip a panel to one tile without restarting its UV or producing zero-area faces.
    ///
    /// Return two outward triangles or no triangles. Shared seam vertices and UV values are
    /// evaluated from the same full panel endpoints in either neighboring tile.
    pub fn clip_to_tile(&self, tile: ChunkId) -> Option<[[PanelVertex; 3]; 2]> {
        let [a, b] = self.span;
        let ends = self.clip_span(tile)?.map(|fraction| {
            let xz = std::array::from_fn(|i| fraction.interpolate(a[i], b[i]));
            let u = fraction.interpolate(0, i32::from(UV_MAX)) as u16;
            (xz, u)
        });
        let ([left_x, left_z], left_u) = ends[0];
        let ([right_x, right_z], right_u) = ends[1];
        if [left_x, left_z] == [right_x, right_z] {
            return None;
        }
        let [lo, hi] = self.height;
        let vertex = |x, y, z, u, v| PanelVertex {
            position_mm: [x, y, z],
            uv: [u, v],
        };
        let lower_a = vertex(left_x, lo, left_z, left_u, 0);
        let upper_a = vertex(left_x, hi, left_z, left_u, UV_MAX);
        let lower_b = vertex(right_x, lo, right_z, right_u, 0);
        let upper_b = vertex(right_x, hi, right_z, right_u, UV_MAX);
        let mut faces = [[lower_a, lower_b, upper_b], [lower_a, upper_b, upper_a]];
        if self.outward == WallSide::Right {
            for face in &mut faces {
                face.swap(1, 2);
            }
        }
        Some(faces)
    }
}
