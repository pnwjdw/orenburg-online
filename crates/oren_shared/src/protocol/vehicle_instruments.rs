//! The optional v19 instrument sample describes one occupied vehicle.
use super::{MAX_VEHICLE_ENGINE_RPM, ProtocolError, VehicleSnapshot};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use serde::{Deserialize, Deserializer, Serializer, de, ser};

const SAMPLE_BYTES: usize = 4;
const ENCODED_BYTES: usize = 6;
const REVERSE_CODE: u8 = 15;
const MAX_FORWARD_GEAR: i8 = 12;

/// Key and engine state of the authoritative ignition switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VehicleIgnition {
    /// Key removed and engine stopped.
    KeyOut,
    /// Key inserted and engine stopped.
    KeyInserted,
    /// Ignition has started the engine.
    Running,
}

/// Exact gear, ignition and RPM from the same fixed step as the vehicle pose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleInstruments {
    /// Index in this snapshot's sorted vehicle array.
    pub vehicle_index: u8,
    /// An actual powertrain ratio in 1–12, or -1 in reverse.
    pub gear: i8,
    /// Key/engine state owned by the server.
    pub ignition: VehicleIgnition,
    /// Rounded authoritative engine speed. Zero while the engine is stopped.
    pub rpm: u16,
}

impl VehicleInstruments {
    fn valid(self) -> bool {
        (self.gear == -1 || (1..=MAX_FORWARD_GEAR).contains(&self.gear))
            && match self.ignition {
                VehicleIgnition::Running => (1..=MAX_VEHICLE_ENGINE_RPM).contains(&self.rpm),
                VehicleIgnition::KeyOut | VehicleIgnition::KeyInserted => self.rpm == 0,
            }
    }

    fn bytes(self) -> [u8; SAMPLE_BYTES] {
        let state = match self.ignition {
            VehicleIgnition::KeyOut => 0,
            VehicleIgnition::KeyInserted => 1,
            VehicleIgnition::Running => 2,
        };
        let gear = if self.gear == -1 {
            REVERSE_CODE
        } else {
            self.gear as u8
        };
        let [low, high] = self.rpm.to_le_bytes();
        [self.vehicle_index, (state << 4) | gear, low, high]
    }

    fn from_bytes([vehicle_index, flags, low, high]: [u8; SAMPLE_BYTES]) -> Option<Self> {
        let ignition = match flags >> 4 {
            0 => VehicleIgnition::KeyOut,
            1 => VehicleIgnition::KeyInserted,
            2 => VehicleIgnition::Running,
            _ => return None,
        };
        let gear = match flags & 15 {
            REVERSE_CODE => -1,
            code => code as i8,
        };
        let sample = Self {
            vehicle_index,
            gear,
            ignition,
            rpm: u16::from_le_bytes([low, high]),
        };
        sample.valid().then_some(sample)
    }
}

pub(super) fn validate(
    value: Option<VehicleInstruments>,
    vehicles: &[VehicleSnapshot],
) -> Result<(), ProtocolError> {
    if let Some(sample) = value
        && (!sample.valid()
            || vehicles
                .get(usize::from(sample.vehicle_index))
                .is_none_or(|vehicle| vehicle.occupants.iter().all(Option::is_none)))
    {
        return Err(ProtocolError::InvalidInput("приборы занятой машины"));
    }
    Ok(())
}

pub(super) fn serialize<S>(sample: &Option<VehicleInstruments>, ser: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let Some(sample) = sample else {
        return ser.serialize_none();
    };
    if !sample.valid() {
        return Err(ser::Error::custom("invalid vehicle instruments"));
    }
    let mut encoded = [0_u8; ENCODED_BYTES];
    let length = STANDARD_NO_PAD
        .encode_slice(sample.bytes(), &mut encoded)
        .map_err(ser::Error::custom)?;
    let value = std::str::from_utf8(&encoded[..length]).map_err(ser::Error::custom)?;
    ser.serialize_str(value)
}

pub(super) fn deserialize<'de, D>(de: D) -> Result<Option<VehicleInstruments>, D::Error>
where
    D: Deserializer<'de>,
{
    let encoded = String::deserialize(de)?;
    if encoded.len() != ENCODED_BYTES {
        return Err(de::Error::custom("invalid length of vehicle instruments"));
    }
    // Some Base64 decoder paths reserve an additional tail byte.
    let mut output = [0_u8; SAMPLE_BYTES + 1];
    let length = STANDARD_NO_PAD
        .decode_slice(encoded, &mut output)
        .map_err(de::Error::custom)?;
    if length != SAMPLE_BYTES {
        return Err(de::Error::custom("partial vehicle instrument sample"));
    }
    let [index, flags, low, high, _] = output;
    let bytes = [index, flags, low, high];
    VehicleInstruments::from_bytes(bytes)
        .map(Some)
        .ok_or_else(|| de::Error::custom("invalid vehicle instrument sample"))
}
