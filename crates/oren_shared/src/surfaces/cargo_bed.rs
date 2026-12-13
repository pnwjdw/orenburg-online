//! Compact dimensions of the pickup bed and both verified tailgate configurations.

use super::SurfaceBox;
use crate::ProtocolError;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};

const BED_WORDS: usize = 8;
const GATE_WORDS: usize = 6;
const BED_BYTES: usize = BED_WORDS * 2;
const MAX_BYTES: usize = (BED_WORDS + GATE_WORDS) * 2;
const CLOSED_WIRE_LENGTH: usize = 22;
const OPEN_WIRE_LENGTH: usize = 38;
const METRES_PER_MILLIMETRE: f32 = 0.001;

/// An open pickup body relative to the centre of its outer bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CargoBedHull {
    bed: [u16; BED_WORDS],
    open_tailgate: Option<[u16; GATE_WORDS]>,
}

impl CargoBedHull {
    /// Validated outer width, height and length, then the cab and tail offsets
    /// from the front, inner half-width, and floor and rail heights from below.
    /// Every value is expressed in millimetres.
    pub fn from_millimeters(dimensions: [u16; BED_WORDS]) -> Result<Self, ProtocolError> {
        let [width, height, length, cab, tail, inner, floor, rail] = dimensions.map(u32::from);
        if !(1_200..=8_000).contains(&width)
            || !(500..=8_000).contains(&height)
            || !(2_000..=16_000).contains(&length)
            || cab < 5
            || tail < cab + 500
            || length < tail + 5
            || inner < 300
            || width < 2 * inner + 10
            || floor < 5
            || rail < floor + 5
            || height < rail + 5
        {
            return Err(ProtocolError::InvalidInput("размеры кузова пикапа"));
        }
        Ok(Self {
            bed: dimensions,
            open_tailgate: None,
        })
    }

    /// Set the verified open deck. The six millimetre dimensions are the cargo
    /// floor edge, deck start and end from the vehicle's front, the deck's
    /// half width, and its lower and upper height from the vehicle's bottom.
    pub fn with_open_tailgate(
        mut self,
        dimensions: [u16; GATE_WORDS],
    ) -> Result<Self, ProtocolError> {
        let [_, _, length, cab, tail, inner, floor, _] = self.bed.map(u32::from);
        let [edge, start, end, half_width, lower, upper] = dimensions.map(u32::from);
        if edge < cab + 500
            || edge > tail
            || start < edge
            || start - edge > 200
            || start >= length
            || end < start + 250
            || end > length + 1000
            || !(300..=inner).contains(&half_width)
            || lower < 5
            || upper < lower + 5
            || upper > floor
        {
            return Err(ProtocolError::InvalidInput(
                "размеры откинутого борта пикапа",
            ));
        }
        self.open_tailgate = Some(dimensions);
        Ok(self)
    }

    /// Whether the verified tailgate is physically lowered.
    pub fn tailgate_open(self) -> bool {
        self.open_tailgate.is_some()
    }

    /// Restore the exact closed contact geometry.
    pub fn closed_tailgate(mut self) -> Self {
        self.open_tailgate = None;
        self
    }

    pub(super) fn outer_size(self) -> [f32; 3] {
        let mut size = self.size();
        if let Some([_, _, rear, _, _, _]) = self.open_tailgate {
            // The unchanged surface origin is the centre of the closed bounds.
            size[2] = size[2].max(2.0 * metres(rear) - size[2]);
        }
        size
    }
    fn size(self) -> [f32; 3] {
        [self.bed[0], self.bed[1], self.bed[2]].map(metres)
    }

    pub(super) fn boxes(self) -> [SurfaceBox; 5] {
        let [_, _, _, cab, tail, inner, floor, rail] = self.bed.map(metres);
        let [x, y, z] = self.size().map(|size| size * 0.5);
        let (cab, tail, floor, rail) = (cab - z, tail - z, floor - y, rail - y);
        let (floor_edge, gate) = match self.open_tailgate.map(|values| values.map(metres)) {
            Some([edge, start, end, half_width, lower, upper]) => (
                edge - z,
                SurfaceBox::from_bounds(
                    [-half_width, lower - y, start - z],
                    [half_width, upper - y, end - z],
                ),
            ),
            None => (z, SurfaceBox::from_bounds([-x, floor, tail], [x, rail, z])),
        };
        [
            SurfaceBox::from_bounds([-x, -y, -z], [x, floor, floor_edge]),
            SurfaceBox::from_bounds([-x, floor, -z], [x, y, cab]),
            SurfaceBox::from_bounds([-x, floor, cab], [-inner, rail, tail]),
            SurfaceBox::from_bounds([inner, floor, cab], [x, rail, tail]),
            gate,
        ]
    }

    /// Check whether the contact is on the interior floor, excluding the cab
    /// roof, rails, and tailgate. Point and tolerance are in local metres.
    pub fn floor_contains(self, point: [f32; 3], tolerance: f32) -> bool {
        let [_, height, length, cab, tail, inner, floor, _] = self.bed.map(metres);
        let floor_edge = self.open_tailgate.map_or(tail, |gate| metres(gate[0]));
        let [x, y, z] = point;
        x.abs() <= inner + tolerance
            && (y - (floor - height * 0.5)).abs() <= tolerance
            && (cab - length * 0.5 - tolerance..=floor_edge - length * 0.5 + tolerance).contains(&z)
    }
}

fn metres(mm: u16) -> f32 {
    f32::from(mm) * METRES_PER_MILLIMETRE
}

impl Serialize for CargoBedHull {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut bytes = [0; MAX_BYTES];
        let dimensions = self
            .bed
            .into_iter()
            .chain(self.open_tailgate.into_iter().flatten());
        for (output, dimension) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(dimensions) {
            output.copy_from_slice(&dimension.to_le_bytes());
        }
        let mut encoded = [0; OPEN_WIRE_LENGTH];
        let byte_count = if self.tailgate_open() {
            MAX_BYTES
        } else {
            BED_BYTES
        };
        let length = STANDARD_NO_PAD
            .encode_slice(&bytes[..byte_count], &mut encoded)
            .map_err(ser::Error::custom)?;
        serializer.serialize_str(str::from_utf8(&encoded[..length]).map_err(ser::Error::custom)?)
    }
}

impl<'de> Deserialize<'de> for CargoBedHull {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CargoBedVisitor;

        impl de::Visitor<'_> for CargoBedVisitor {
            type Value = CargoBedHull;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .write_str("22 or 38 base64 characters for the pickup bed and lowered gate")
            }

            fn visit_str<E: de::Error>(self, encoded: &str) -> Result<Self::Value, E> {
                let expected = match encoded.len() {
                    CLOSED_WIRE_LENGTH => BED_BYTES,
                    OPEN_WIRE_LENGTH => MAX_BYTES,
                    length => return Err(E::invalid_length(length, &self)),
                };
                let mut bytes = [0; MAX_BYTES];
                let length = STANDARD_NO_PAD
                    .decode_slice(encoded, &mut bytes)
                    .map_err(E::custom)?;
                if length != expected {
                    return Err(E::invalid_length(length, &self));
                }
                let dimension = |i: usize| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]);
                let bed = CargoBedHull::from_millimeters(std::array::from_fn(dimension))
                    .map_err(E::custom)?;
                if length == BED_BYTES {
                    return Ok(bed);
                }
                bed.with_open_tailgate(std::array::from_fn(|i| dimension(BED_WORDS + i)))
                    .map_err(E::custom)
            }
        }

        deserializer.deserialize_str(CargoBedVisitor)
    }
}
