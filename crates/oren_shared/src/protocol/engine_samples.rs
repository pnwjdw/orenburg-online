use crate::ProtocolError;
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use serde::{Deserialize, Deserializer, Serializer, de, ser};

/// Maximum number of audible, running engines in a snapshot.
pub const MAX_VEHICLE_ENGINE_SAMPLES: usize = 8;
/// Maximum RPM of the authoritative powertrain.
pub const MAX_VEHICLE_ENGINE_RPM: u16 = 6_300;

const SAMPLE_BYTES: usize = 4;
const MAX_BYTES: usize = SAMPLE_BYTES * MAX_VEHICLE_ENGINE_SAMPLES;
const MAX_ENCODED: usize = (4 * MAX_BYTES).div_ceil(3);

/// One running engine measured in the same fixed step as its vehicle pose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleEngineSample {
    /// Index in this packet's ID-sorted vehicle list. It is not a persistent identity.
    pub vehicle_index: u8,
    /// Authoritative engine revolutions per minute rounded to an integer.
    pub rpm: u16,
    /// Accepted driveline torque divided by available torque, on a scale of 0–255.
    pub load: u8,
}

impl VehicleEngineSample {
    fn bytes(self) -> [u8; SAMPLE_BYTES] {
        let [low, high] = self.rpm.to_le_bytes();
        [self.vehicle_index, low, high, self.load]
    }

    fn from_bytes([vehicle_index, low, high, load]: [u8; SAMPLE_BYTES]) -> Self {
        Self {
            vehicle_index,
            rpm: u16::from_le_bytes([low, high]),
            load,
        }
    }
}

pub(super) fn validate(
    samples: &[VehicleEngineSample],
    vehicles: usize,
    has_listener: bool,
) -> Result<(), ProtocolError> {
    if samples.len() > MAX_VEHICLE_ENGINE_SAMPLES
        || (!has_listener && !samples.is_empty())
        || samples
            .windows(2)
            .any(|pair| pair[0].vehicle_index >= pair[1].vehicle_index)
        || samples.iter().any(|sample| {
            usize::from(sample.vehicle_index) >= vehicles
                || !(1..=MAX_VEHICLE_ENGINE_RPM).contains(&sample.rpm)
        })
    {
        return Err(ProtocolError::InvalidInput("состояние слышимых двигателей"));
    }
    Ok(())
}

// Optional v19 member "e", unpadded Base64 of one to eight fixed entries.
// Each entry is [vehicle index, RPM low byte, RPM high byte, accepted load].
pub(super) fn serialize<S>(
    samples: &[VehicleEngineSample],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if !(1..=MAX_VEHICLE_ENGINE_SAMPLES).contains(&samples.len()) {
        return Err(ser::Error::custom(
            "engine sample count outside the wire bound",
        ));
    }
    let mut bytes = [0_u8; MAX_BYTES];
    let mut encoded = [0_u8; MAX_ENCODED];
    for (dest, sample) in bytes
        .as_chunks_mut::<SAMPLE_BYTES>()
        .0
        .iter_mut()
        .zip(samples)
    {
        dest.copy_from_slice(&sample.bytes());
    }
    let count = STANDARD_NO_PAD
        .encode_slice(&bytes[..samples.len() * SAMPLE_BYTES], &mut encoded)
        .map_err(ser::Error::custom)?;
    let text = std::str::from_utf8(&encoded[..count]).map_err(ser::Error::custom)?;
    serializer.serialize_str(text)
}

pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Vec<VehicleEngineSample>, D::Error>
where
    D: Deserializer<'de>,
{
    let encoded = String::deserialize(deserializer)?;
    if encoded.is_empty() || encoded.len() > MAX_ENCODED {
        return Err(de::Error::custom(
            "encoded engine sample block outside the wire bound",
        ));
    }
    // Decode-slice implementations may conservatively reserve one extra tail byte.
    let mut bytes = [0_u8; MAX_BYTES + 1];
    let count = STANDARD_NO_PAD
        .decode_slice(encoded, &mut bytes)
        .map_err(de::Error::custom)?;
    if count == 0 || count > MAX_BYTES || !count.is_multiple_of(SAMPLE_BYTES) {
        return Err(de::Error::custom("partial engine sample on the wire"));
    }
    Ok(bytes[..count]
        .as_chunks::<SAMPLE_BYTES>()
        .0
        .iter()
        .copied()
        .map(VehicleEngineSample::from_bytes)
        .collect())
}
