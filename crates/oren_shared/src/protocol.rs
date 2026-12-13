//! Typed, versioned, bounded protocol with validation at both codec boundaries.

use crate::{CharacterId, NetId, PlayerId, ProtocolError};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

mod climate;
mod engine_samples;
mod vehicle_damage;
mod vehicle_instruments;
mod vehicle_lights;
mod water;
mod weapons;

pub use climate::*;
pub use engine_samples::{MAX_VEHICLE_ENGINE_RPM, MAX_VEHICLE_ENGINE_SAMPLES, VehicleEngineSample};
pub use vehicle_damage::*;
pub use vehicle_instruments::{VehicleIgnition, VehicleInstruments};
pub use vehicle_lights::{
    HeadlightBeam, VehicleCabin, VehicleLights, WiperMode, blink_lit, wiper_sweep,
};
pub use water::{WaterMode, WaterState};
pub use weapons::*;

/// Wire schema version. Incompatible changes require an explicit increment.
pub const PROTOCOL_VERSION: u16 = 22;
/// Maximum accepted packet size, before any deserialization allocation.
pub const MAX_PACKET_BYTES: usize = 64 * 1024;
/// Maximum chat or command length measured in Unicode scalar values.
pub const MAX_MESSAGE_CHARACTERS: usize = 144;
/// Maximum formatted server display text, measured in Unicode scalars.
pub const MAX_SERVER_TEXT_CHARACTERS: usize = 4096;
/// Maximum supported local chat hearing radius in metres.
pub const MAX_HEARING_RADIUS_METERS: f32 = 500.0;
/// Maximum number of server-created vehicles replicated at once.
pub const MAX_WORLD_VEHICLES: usize = 50;
/// Maximum text length for a rejected map transfer, in Unicode characters.
pub const MAX_MAP_TRAVEL_REASON_CHARACTERS: usize = 256;

/// Semantic validation required for every payload sent through Transport.
pub trait Validate {
    /// Reject nonfinite, out-of-range, or otherwise invalid input.
    fn validate(&self) -> Result<(), ProtocolError>;
}

/// Versioned envelope around a directional payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet<T> {
    /// Explicit wire schema version.
    pub protocol_version: u16,
    /// Typed payload, never arbitrary executable data.
    pub payload: T,
}

/// Encode a validated payload with this process's protocol version.
pub fn encode_packet<T: Serialize + Validate>(payload: &T) -> Result<Vec<u8>, ProtocolError> {
    payload.validate()?;
    let bytes = serde_json::to_vec(&Packet {
        protocol_version: PROTOCOL_VERSION,
        payload,
    })
    .map_err(|error| ProtocolError::Codec(error.to_string()))?;
    check_size(bytes.len())?;
    Ok(bytes)
}

/// Decode only bounded packets of the expected version and validate their values.
pub fn decode_packet<T: DeserializeOwned + Validate>(bytes: &[u8]) -> Result<T, ProtocolError> {
    check_size(bytes.len())?;
    let packet: Packet<T> =
        serde_json::from_slice(bytes).map_err(|error| ProtocolError::Codec(error.to_string()))?;
    if packet.protocol_version != PROTOCOL_VERSION {
        return Err(ProtocolError::VersionMismatch {
            expected: PROTOCOL_VERSION,
            found: packet.protocol_version,
        });
    }
    packet.payload.validate()?;
    Ok(packet.payload)
}

fn check_size(actual: usize) -> Result<(), ProtocolError> {
    if actual > MAX_PACKET_BYTES {
        Err(ProtocolError::PacketTooLarge {
            actual,
            maximum: MAX_PACKET_BYTES,
        })
    } else {
        Ok(())
    }
}

fn valid_text(text: &str, maximum: usize) -> Result<(), ProtocolError> {
    if text.trim().is_empty()
        || text.chars().count() > maximum
        || text.chars().any(char::is_control)
    {
        Err(ProtocolError::InvalidInput(
            "пустой, слишком длинный или управляющий текст",
        ))
    } else {
        Ok(())
    }
}

/// Server-assigned authority; clients cannot grant this to themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Permission {
    /// Normal player commands and role-play speech.
    Player,
    /// Development/admin commands; granted locally in single-player.
    Dev,
}

/// Physical-key intentions for one fixed simulation step, not a client transform.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerInput {
    /// Normalized local horizontal direction: right, forward.
    pub movement: [f32; 2],
    /// Camera orientation in radians; yaw may wrap freely.
    pub view_yaw: f32,
    /// Camera vertical orientation in radians, in [-pi/2, pi/2].
    pub view_pitch: f32,
    /// Jump or traversal intention.
    pub jump: bool,
    /// Crouch or dive intention.
    pub crouch: bool,
    /// Sprint intention.
    pub sprint: bool,
    /// Slow walking intention.
    pub walk: bool,
    /// Primary weapon action.
    pub fire: bool,
    /// Aiming intention.
    pub aim: bool,
    /// Reload intention.
    pub reload: bool,
    /// Context interaction intention.
    pub interact: bool,
}

/// Discrete press edges retained across render/transport timing boundaries.
/// This is local bookkeeping; PlayerInput remains the versioned wire level state.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEdges {
    /// A jump press occurred.
    pub jump: bool,
    /// A fire press occurred.
    pub fire: bool,
    /// A reload press occurred.
    pub reload: bool,
    /// An interaction press occurred.
    pub interact: bool,
}

impl InputEdges {
    /// Accumulate rising edges without losing a press followed by a release in one step.
    pub fn record_rising(&mut self, previous: &PlayerInput, current: &PlayerInput) {
        self.jump |= current.jump && !previous.jump;
        self.fire |= current.fire && !previous.fire;
        self.reload |= current.reload && !previous.reload;
        self.interact |= current.interact && !previous.interact;
    }
    /// Carry latched edges into the next input sample, leaving continuous controls intact.
    pub fn apply_to(&self, input: &mut PlayerInput) {
        input.jump |= self.jump;
        input.fire |= self.fire;
        input.reload |= self.reload;
        input.interact |= self.interact;
    }
}

impl Validate for PlayerInput {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !self.movement.iter().all(|value| value.is_finite())
            || self.movement[0].hypot(self.movement[1]) > 1.001
            || !self.view_yaw.is_finite()
            || !self.view_pitch.is_finite()
            || self.view_pitch.abs() > std::f32::consts::FRAC_PI_2
        {
            return Err(ProtocolError::InvalidInput(
                "направление или угол персонажа",
            ));
        }
        Ok(())
    }
}

/// Continuous controls of a server-owned vehicle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct VehicleInput {
    /// Accelerator in [0, 1].
    pub throttle: f32,
    /// Brake/reverse pedal in [0, 1].
    pub brake: f32,
    /// Steering wheel in [-1, 1].
    pub steering: f32,
    /// Parking brake intention.
    pub handbrake: bool,
}

impl Validate for VehicleInput {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !self.throttle.is_finite()
            || !self.brake.is_finite()
            || !self.steering.is_finite()
            || !(0.0..=1.0).contains(&self.throttle)
            || !(0.0..=1.0).contains(&self.brake)
            || !(-1.0..=1.0).contains(&self.steering)
        {
            return Err(ProtocolError::InvalidInput("органы управления машиной"));
        }
        Ok(())
    }
}

/// Discrete requests bound to the vehicle controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VehicleAction {
    /// Approach the driver seat, or get out of an occupied seat.
    DriverSeat,
    /// Approach an available passenger seat.
    PassengerSeat,
    /// Insert or remove the ignition key.
    Key,
    /// Start or stop the engine.
    Engine,
    /// Toggle the door belonging to the current seat.
    SeatDoor,
    /// Toggle one particular authored panel.
    Panel(VehiclePanel),
    /// Lock or unlock the current vehicle.
    Lock,
    /// Operate the nearest reachable vehicle panel while standing outside.
    NearbyPanel,
    /// Headlight switch: off → low → high.
    Lights,
    /// Left turn signal on or off.
    IndicatorLeft,
    /// Right turn signal on or off.
    IndicatorRight,
    /// Hazard warning lights on or off.
    Hazard,
    /// One honk of the horn.
    Horn,
    /// Wiper switch: off → intermittent → slow → fast.
    Wipers,
    /// One spray of the washer, with a few sweeps.
    Washer,
    /// The occupant's own window down or up.
    Window,
    /// Interior light on or off.
    InteriorLight,
}

/// Stable panel order shared by the command numbers and the compact snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum VehiclePanel {
    /// Left front door.
    DoorFrontLeft,
    /// Right front door.
    DoorFrontRight,
    /// Left rear door.
    DoorRearLeft,
    /// Right rear door.
    DoorRearRight,
    /// Engine compartment panel.
    Hood,
    /// Rear hatch, door or cargo panel.
    Trunk,
}

impl VehiclePanel {
    /// All stock panel slots in wire order.
    pub const ALL: [Self; 6] = [
        Self::DoorFrontLeft,
        Self::DoorFrontRight,
        Self::DoorRearLeft,
        Self::DoorRearRight,
        Self::Hood,
        Self::Trunk,
    ];

    /// Stock GLB node name used by the presentation and source catalogue.
    pub const fn node(self) -> &'static str {
        match self {
            Self::DoorFrontLeft => "door_fl",
            Self::DoorFrontRight => "door_fr",
            Self::DoorRearLeft => "door_rl",
            Self::DoorRearRight => "door_rr",
            Self::Hood => "hood",
            Self::Trunk => "trunk",
        }
    }

    /// The physical door selected by the one-based chat argument.
    pub fn door(number: i64) -> Option<Self> {
        match number {
            1 => Some(Self::DoorFrontLeft),
            2 => Some(Self::DoorFrontRight),
            3 => Some(Self::DoorRearLeft),
            4 => Some(Self::DoorRearRight),
            _ => None,
        }
    }
}

/// Authoritative open targets and central lock. Closed and unlocked is zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VehiclePanels(u8);

impl VehiclePanels {
    const LOCK: u8 = 1 << 6;

    fn is_default(&self) -> bool {
        self.0 == 0
    }

    /// Whether an individual panel has an open target.
    pub fn open(self, panel: VehiclePanel) -> bool {
        self.0 & (1 << panel as u8) != 0
    }

    /// Change the authoritative target for one panel.
    pub fn set_open(&mut self, panel: VehiclePanel, open: bool) {
        let bit = 1 << panel as u8;
        self.0 = if open { self.0 | bit } else { self.0 & !bit };
    }

    /// Whether central locking disallows a new approach to a door.
    pub fn locked(self) -> bool {
        self.0 & Self::LOCK != 0
    }

    /// Change the authoritative central lock state.
    pub fn set_locked(&mut self, locked: bool) {
        self.0 = if locked {
            self.0 | Self::LOCK
        } else {
            self.0 & !Self::LOCK
        };
    }
}

/// Plain player speech. Formatting is interpreted only by the presentation layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// UTF-8 body, bounded in characters rather than bytes.
    pub text: String,
}

impl Validate for ChatMessage {
    fn validate(&self) -> Result<(), ProtocolError> {
        valid_text(&self.text, MAX_MESSAGE_CHARACTERS)
    }
}

/// A command request that only the authoritative simulation may execute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    /// Client request identity used to correlate a response, not entity identity.
    pub request_id: u64,
    /// Slash command and arguments as typed by the player.
    pub text: String,
}

impl Validate for CommandRequest {
    fn validate(&self) -> Result<(), ProtocolError> {
        valid_text(&self.text, MAX_MESSAGE_CHARACTERS)?;
        if !self.text.starts_with('/') {
            return Err(ProtocolError::InvalidInput("команда должна начинаться с /"));
        }
        Ok(())
    }
}

/// A requested point on the city map. The server chooses a physical height and support.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapTravelRequest {
    /// Nonzero monotonically increasing map interaction sequence for this connection.
    pub sequence: u64,
    /// Horizontal X/Z in Orenburg's projected metre coordinates.
    pub target_xz: [f32; 2],
}

impl Validate for MapTravelRequest {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.sequence == 0
            || !crate::surfaces::is_world_position([self.target_xz[0], 0.0, self.target_xz[1]])
        {
            return Err(ProtocolError::InvalidInput("назначение переноса по карте"));
        }
        Ok(())
    }
}

/// An authoritative result for a previously received map request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapTravelReply {
    /// Request sequence echoed by the server.
    pub sequence: u64,
    /// Whether the map is preparing, arrived or rejected this destination.
    pub outcome: MapTravelOutcome,
}

/// Result at the server's real preparation or commit boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum MapTravelOutcome {
    /// The old world is still present while verified map collision prepares.
    Preparing,
    /// The server committed the physical capsule to the verified destination.
    Arrived {
        /// Authoritative world coordinates of the placed capsule center, in metres.
        position: [f32; 3],
    },
    /// The request could not transfer the player.
    Rejected {
        /// Bounded user-facing reason; the client may keep the map open.
        reason: String,
    },
}

impl Validate for MapTravelReply {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.sequence == 0 {
            return Err(ProtocolError::InvalidInput("номер переноса по карте"));
        }
        match &self.outcome {
            MapTravelOutcome::Preparing => Ok(()),
            MapTravelOutcome::Arrived { position } => {
                if crate::surfaces::is_world_position(*position) {
                    Ok(())
                } else {
                    Err(ProtocolError::InvalidInput("координаты прибытия по карте"))
                }
            }
            MapTravelOutcome::Rejected { reason } => {
                valid_text(reason, MAX_MAP_TRAVEL_REASON_CHARACTERS)
            }
        }
    }
}

/// Messages accepted from a client connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Initial handshake; permission and stable IDs are assigned by the server.
    Hello {
        /// Display name, at most 32 Unicode characters.
        name: String,
    },
    /// Sequenced per-step character intention.
    PlayerInput {
        /// Monotonic input sequence within the connection.
        sequence: u64,
        /// Physical movement/action intentions.
        input: PlayerInput,
    },
    /// Sequenced per-step vehicle intention, subject to server seat validation.
    VehicleInput {
        /// Monotonic input sequence.
        sequence: u64,
        /// Target vehicle identity.
        vehicle: NetId,
        /// Physical driving intentions.
        input: VehicleInput,
    },
    /// Ordered key press for an interaction with the nearest or current vehicle.
    VehicleAction {
        /// Monotonic press sequence within the connection.
        sequence: u64,
        /// Requested interaction, evaluated against authoritative state.
        action: VehicleAction,
    },
    /// Install a complete compatible configuration on an owned parked vehicle.
    SetVehicle {
        /// Monotonic interaction sequence within the sender's connection.
        sequence: u64,
        /// Target and verified configuration selected in the vehicle menu.
        choice: VehicleCustomization,
    },
    /// Speech with no client-side world mutation.
    Chat(ChatMessage),
    /// Declarative command request.
    Command(CommandRequest),
    /// A map click requesting authoritative camera-independent travel.
    MapTravel(MapTravelRequest),
    /// Chosen outfit, colouring and figure/face of the own character.
    SetLook(CharacterLook),
    /// Orderly connection shutdown.
    Disconnect,
}

impl Validate for ClientMessage {
    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Hello { name } => valid_text(name, 32),
            Self::PlayerInput { input, .. } => input.validate(),
            Self::VehicleInput { input, .. } => input.validate(),
            Self::SetVehicle { choice, .. } => choice.validate(),
            Self::Chat(message) => message.validate(),
            Self::Command(command) => command.validate(),
            Self::MapTravel(request) => request.validate(),
            Self::SetLook(look) => look.validate(),
            Self::Disconnect | Self::VehicleAction { .. } => Ok(()),
        }
    }
}

/// Appearance settings for a specific authoritative stock model instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleCustomization {
    /// The owned vehicle whose configuration is being replaced.
    pub vehicle: NetId,
    /// Exact stock revision selected in the menu.
    pub stock_sha256: String,
    /// At most one compatible part per authored attachment slot.
    pub parts: Vec<String>,
    /// Selected sRGB colour. The stock value is used when omitted.
    pub paint: Option<[u8; 3]>,
}

/// Maximum distance from a player to a parked car's origin for menu tuning.
pub const VEHICLE_TUNING_DISTANCE: f32 = 12.0;

/// Maximum linear speed, in metres per second, for a vehicle being tuned.
pub const VEHICLE_TUNING_SPEED: f32 = 0.3;

impl Validate for VehicleCustomization {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !vehicle_digest(&self.stock_sha256) {
            return Err(ProtocolError::InvalidInput("кузов для тюнинга"));
        }
        validate_vehicle_parts(&self.parts)
    }
}

fn vehicle_identifier(name: &str) -> bool {
    name.len() <= 64
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn vehicle_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn validate_vehicle_parts(parts: &[String]) -> Result<(), ProtocolError> {
    let mut seen = std::collections::BTreeSet::new();
    if parts.len() > 8
        || parts
            .iter()
            .any(|id| !vehicle_identifier(id) || !seen.insert(id))
    {
        return Err(ProtocolError::InvalidInput("детали тюнинга"));
    }
    Ok(())
}

/// Server-assigned identity and permission associated with a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerIdentity {
    /// Stable player/account ID.
    pub player: PlayerId,
    /// Stable role-play character ID.
    pub character: CharacterId,
    /// Network identity of the current physical character entity.
    pub entity: NetId,
    /// Validated UTF-8 display name.
    pub name: String,
    /// Authoritative permission, never accepted from Hello.
    pub permission: Permission,
}

/// Physical reason that the authoritative capsule left a supporting surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TakeoffCause {
    /// A grounded, uncrouched jump press was accepted by the motor.
    Jump,
    /// The capsule walked or slid off its previous support.
    Ledge,
}

impl Validate for TakeoffCause {
    fn validate(&self) -> Result<(), ProtocolError> {
        Ok(())
    }
}

/// Authoritative airborne change, independent of animation or client prediction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MotionChange {
    /// The capsule has physically left its support.
    Takeoff {
        /// Accepted jump or loss of support.
        cause: TakeoffCause,
    },
    /// A previously airborne capsule found a walkable supporting surface.
    Landed {
        /// Descent from the highest airborne foot position to the contact, in metres.
        fall_height_m: f32,
        /// Downward speed before collision projection or ground snap, in metres/second.
        impact_speed_mps: f32,
    },
}

impl Validate for MotionChange {
    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Takeoff { cause } => cause.validate(),
            Self::Landed {
                fall_height_m,
                impact_speed_mps,
            } if fall_height_m.is_finite()
                && *fall_height_m >= 0.0
                && impact_speed_mps.is_finite()
                && *impact_speed_mps >= 0.0 =>
            {
                Ok(())
            }
            Self::Landed { .. } => Err(ProtocolError::InvalidInput(
                "высота или скорость приземления",
            )),
        }
    }
}

/// Reliable per-character transition identity with the completed authoritative tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionTransition {
    /// Strictly increasing identity for this character, beginning at one.
    pub serial: u64,
    /// Completed authoritative step that produced this physical change.
    pub tick: u64,
    /// Physical change and its measured landing data.
    pub change: MotionChange,
}

impl Validate for MotionTransition {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.serial == 0 || self.tick == 0 {
            return Err(ProtocolError::InvalidInput(
                "номер или шаг физического перехода",
            ));
        }
        self.change.validate()
    }
}

/// The nearest verified walkable surface at the current authoritative step.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundSupport {
    /// A world-space contact point on the supporting collider, in metres.
    pub point: [f32; 3],
    /// Unit world-space surface normal pointing upward, at most 60 degrees from Y.
    pub normal: [f32; 3],
    /// Collider-local coordinates when the supporting surface is replicated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<crate::SurfaceContact>,
}

impl Validate for GroundSupport {
    fn validate(&self) -> Result<(), ProtocolError> {
        if let Some(surface) = self.surface {
            surface.validate()?;
        }
        let length_squared: f64 = self
            .normal
            .iter()
            .map(|value| f64::from(*value).powi(2))
            .sum();
        if !crate::surfaces::is_world_position(self.point)
            || !self.normal.iter().all(|value| value.is_finite())
            || (length_squared - 1.0).abs() > 0.001
            || self.normal[1] < 0.499
        {
            return Err(ProtocolError::InvalidInput("плоскость физической опоры"));
        }
        Ok(())
    }
}

/// One worn wardrobe item and its sRGB colour (0–255).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookItem {
    /// Wardrobe item id (`top/tshirt-oversize`).
    pub id: String,
    /// Chosen colour; `None` keeps the item's own.
    pub color: Option<[u8; 3]>,
}

/// Outfit, colouring and figure/face of a character, chosen by the player and
/// kept by the server (later: shops, barber, gym).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterLook {
    /// Worn items (at most one per slot, validated by the client catalog).
    pub outfit: Vec<LookItem>,
    /// Figure and face shapes by name, -100..=100 percent.
    pub shape: Vec<(String, i8)>,
    /// Hair colour.
    pub hair: Option<[u8; 3]>,
    /// Beard colour.
    pub beard: Option<[u8; 3]>,
    /// Eyebrow colour.
    pub brows: Option<[u8; 3]>,
    /// Iris colour.
    pub eyes: Option<[u8; 3]>,
    /// Skin tone multiplier.
    pub skin: Option<[u8; 3]>,
}

fn valid_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'/' | b'-' | b'_')
        })
}

impl Validate for CharacterLook {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.outfit.len() > 8
            || self.shape.len() > 32
            || self.outfit.iter().any(|item| !valid_name(&item.id))
            || self
                .shape
                .iter()
                .any(|(name, value)| !valid_name(name) || !(-100..=100).contains(value))
        {
            return Err(ProtocolError::InvalidInput("недопустимая внешность"));
        }
        Ok(())
    }
}

/// Observed phase of the accepted low-ledge jump at the enclosing snapshot tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LowLedgePhase {
    /// The airborne capsule has positive vertical velocity.
    #[serde(rename = "u")]
    Rising,
    /// The capsule has reached the apex or is descending.
    #[serde(rename = "d")]
    Falling,
    /// The nearest walkable contact is the verified top of the same obstacle.
    #[serde(rename = "m")]
    Mounted,
}

/// Verified geometry of a jump onto an upright low platform.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LowLedgeTraversal {
    /// Upper edge and approach-side outward normal in actual collider space.
    #[serde(rename = "e")]
    pub edge: crate::SurfaceContact,
    /// Rise in metres from the last walkable support plane to the edge.
    #[serde(rename = "h")]
    pub height_m: f32,
    /// Physical phase paired with the ordinary motion transition in this snapshot.
    #[serde(rename = "p")]
    pub phase: LowLedgePhase,
}

impl LowLedgeTraversal {
    /// Check the measured rise against the low-ledge band in the traversal table.
    pub fn contains_height(height_m: f32) -> bool {
        height_m > 0.35 && height_m <= 1.0
    }
}

impl Validate for LowLedgeTraversal {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.edge.validate()?;
        if !Self::contains_height(self.height_m) {
            return Err(ProtocolError::InvalidInput("высота низкого уступа"));
        }
        Ok(())
    }
}

/// Minimal authoritative character state, extended with versioned subsystem state later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    /// Water is reported only when in contact with an authoritative water column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water: Option<WaterState>,
    /// Latest physical transition retained when intermediate snapshots coalesce.
    pub motion: Option<MotionTransition>,
    /// Optional v16 proof of an accepted and still live low-ledge jump.
    #[serde(default, rename = "tr", skip_serializing_if = "Option::is_none")]
    pub low_ledge: Option<LowLedgeTraversal>,
    /// Authoritative appearance, changed through validated gameplay commands.
    pub skin: crate::skins::SkinId,
    /// Chosen outfit, colouring and figure/face (empty: the skin's default).
    #[serde(default)]
    pub look: CharacterLook,
    /// Full standing height used by presentation while the physical capsule crouches.
    pub standing_height: f32,
    /// Ownership and authority metadata.
    pub identity: PlayerIdentity,
    /// Local world position in meters, Y up.
    pub position: [f32; 3],
    /// World velocity in meters per second.
    pub velocity: [f32; 3],
    /// Body heading in radians.
    pub body_yaw: f32,
    /// Health in [0, 100].
    pub health: f32,
    /// Armour in [0, 100].
    pub armour: f32,
    /// Actual contact state established by the authoritative capsule motor.
    pub grounded: bool,
    /// Latest verified closest support; absent in air or beside an obstructing steep edge.
    #[serde(default)]
    pub ground_support: Option<GroundSupport>,
    /// Actual posture; standing may be refused beneath an obstruction.
    pub crouched: bool,
    /// Remaining sprint reserve normalized to [0, 1].
    pub stamina: f32,
    /// Actual physical height, including both capsule hemispheres.
    pub capsule_height: f32,
    /// Actual horizontal radius of the physical capsule.
    pub capsule_radius: f32,
}

impl Validate for PlayerSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        if let Some(water) = self.water {
            water.validate()?;
        }
        if let Some(motion) = self.motion {
            motion.validate()?;
        }
        if let Some(ledge) = self.low_ledge {
            ledge.validate()?;
            let coherent = match (ledge.phase, self.motion.map(|motion| motion.change)) {
                (LowLedgePhase::Mounted, Some(MotionChange::Landed { .. })) => {
                    self.grounded
                        && self
                            .ground_support
                            .and_then(|support| support.surface)
                            .is_some_and(|support| support.key == ledge.edge.key)
                }
                (
                    phase,
                    Some(MotionChange::Takeoff {
                        cause: TakeoffCause::Jump,
                    }),
                ) => {
                    !self.grounded
                        && match phase {
                            LowLedgePhase::Rising => self.velocity[1] > 0.0,
                            LowLedgePhase::Falling => self.velocity[1] <= 0.0,
                            LowLedgePhase::Mounted => false,
                        }
                }
                _ => false,
            };
            if !coherent || self.health <= 0.0 || self.crouched {
                return Err(ProtocolError::InvalidInput("фаза низкого уступа"));
            }
        }
        valid_text(&self.identity.name, 32)?;
        self.look.validate()?;
        if !crate::surfaces::is_world_position(self.position)
            || !self.velocity.iter().all(|value| value.is_finite())
            || !self.body_yaw.is_finite()
            || !self.health.is_finite()
            || !self.armour.is_finite()
            || !self.stamina.is_finite()
            || !self.standing_height.is_finite()
            || !(0.7..=2.5).contains(&self.standing_height)
            || !(0.0..=100.0).contains(&self.health)
            || !(0.0..=100.0).contains(&self.armour)
            || !(0.0..=1.0).contains(&self.stamina)
            || !self.capsule_height.is_finite()
            || !self.capsule_radius.is_finite()
            || !(0.7..=2.5).contains(&self.capsule_height)
            || !(0.1..=0.8).contains(&self.capsule_radius)
            || self.capsule_height < 2.0 * self.capsule_radius
        {
            return Err(ProtocolError::InvalidInput("состояние персонажа"));
        }
        if let Some(support) = self.ground_support {
            support.validate()?;
            let distance_squared: f64 = support
                .point
                .iter()
                .zip(self.position)
                .map(|(point, position)| (f64::from(*point) - f64::from(position)).powi(2))
                .sum();
            let reach = f64::from(self.capsule_height) * 0.5 + f64::from(self.capsule_radius) + 0.1;
            if !self.grounded || distance_squared > reach * reach {
                return Err(ProtocolError::InvalidInput("опора вне контакта персонажа"));
            }
        }
        Ok(())
    }
}

/// Authoritative articulation of one wheel in chassis space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f32; 4]", into = "[f32; 4]")]
pub struct VehicleWheelPose {
    /// Spin in radians along the positive driving direction, wrapped at one turn.
    pub spin: f32,
    /// Signed angular velocity used to interpolate through full turns.
    pub spin_rate: f32,
    /// Steering angle in radians, positive turns right.
    pub steer: f32,
    /// Vertical displacement from the authored stock wheel pivot in metres.
    pub lift: f32,
}

impl From<[f32; 4]> for VehicleWheelPose {
    fn from([spin, spin_rate, steer, lift]: [f32; 4]) -> Self {
        Self {
            spin,
            spin_rate,
            steer,
            lift,
        }
    }
}

impl From<VehicleWheelPose> for [f32; 4] {
    fn from(wheel: VehicleWheelPose) -> Self {
        [wheel.spin, wheel.spin_rate, wheel.steer, wheel.lift]
    }
}

impl Validate for VehicleWheelPose {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !(0.0..=std::f32::consts::TAU).contains(&self.spin)
            || !(-2000.0..=2000.0).contains(&self.spin_rate)
            || !(-1.2..=1.2).contains(&self.steer)
            || !(-0.85..=0.5).contains(&self.lift)
        {
            return Err(ProtocolError::InvalidInput("положение колеса"));
        }
        Ok(())
    }
}

/// Authoritative root pose and stock-model identity for one vehicle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleSnapshot {
    /// Stable identity shared by the vehicle and its collider descriptor.
    pub id: NetId,
    /// Owner allowed to change the configuration in the tuning menu.
    pub owner: PlayerId,
    /// Stable installed model ID.
    pub model: String,
    /// Digest of the stock GLB whose dimensions the server uses.
    #[serde(rename = "sha")]
    pub model_sha256: String,
    /// Root position and rotation in GLB space at the authoritative tick.
    #[serde(rename = "p", with = "vehicle_pose_wire")]
    pub pose: crate::SurfacePose,
    /// Velocity of the physical body in world metres per second.
    #[serde(rename = "v", with = "float_wire")]
    pub velocity: [f32; 3],
    /// Optional body colour as three sRGB bytes.
    pub paint: Option<[u8; 3]>,
    /// Stable players occupying the front seats, driver then passenger.
    #[serde(default, skip_serializing_if = "unoccupied")]
    pub occupants: [Option<PlayerId>; 2],
    /// Accepted physical wheel articulation in order FL, FR, RL, RR.
    #[serde(rename = "w", with = "wheel_wire")]
    pub wheels: [VehicleWheelPose; 4],
    /// Accepted non-steering middle axle articulation, left then right.
    #[serde(
        default,
        rename = "m",
        with = "wheel_wire::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub middle_wheels: Option<[VehicleWheelPose; 2]>,
    /// Accepted second axle for a four-axle stock model, left then right.
    #[serde(
        default,
        rename = "f",
        with = "wheel_wire::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub front_middle_wheels: Option<[VehicleWheelPose; 2]>,
    /// Open targets and central lock, omitted when stock is closed and unlocked.
    #[serde(
        default,
        rename = "a",
        skip_serializing_if = "VehiclePanels::is_default"
    )]
    pub panels: VehiclePanels,
    /// Exterior lamps and horn, omitted when all are off.
    #[serde(
        default,
        rename = "l",
        skip_serializing_if = "VehicleLights::is_default"
    )]
    pub lights: VehicleLights,
    /// Wipers, washer, driver's window and interior light, omitted when off.
    #[serde(
        default,
        rename = "c",
        skip_serializing_if = "VehicleCabin::is_default"
    )]
    pub cabin: VehicleCabin,
    /// Accepted part IDs in attachment-slot order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// Registration number without the region (Russian format; region 56 is
    /// printed beside it), at most [`MAX_PLATE_CHARS`] characters.
    #[serde(default, rename = "n", skip_serializing_if = "String::is_empty")]
    pub plate: String,
    /// Dirt and water on the body, 0..=255 each.
    #[serde(default, rename = "g", skip_serializing_if = "is_clean")]
    pub grime: [u8; 2],
}

/// Longest registration number without the region.
pub const MAX_PLATE_CHARS: usize = 9;

/// Letters allowed on Russian plates: the twelve with Latin lookalikes.
pub const PLATE_LETTERS: [char; 12] = ['А', 'В', 'Е', 'К', 'М', 'Н', 'О', 'Р', 'С', 'Т', 'У', 'Х'];

/// A plate uses only plate letters, digits and spaces.
pub fn valid_plate(plate: &str) -> bool {
    plate.chars().count() <= MAX_PLATE_CHARS
        && plate
            .chars()
            .all(|c| c.is_ascii_digit() || c == ' ' || PLATE_LETTERS.contains(&c))
}

fn is_clean(grime: &[u8; 2]) -> bool {
    *grime == [0, 0]
}

fn unoccupied(occupants: &[Option<PlayerId>; 2]) -> bool {
    occupants.iter().all(Option::is_none)
}

// These snapshot fields carry little-endian f32 words in fixed-length,
// unpadded Base64. The stack buffers are sized for the four primary wheels,
// and the length is checked before decoding into them.
mod float_wire {
    use base64::{Engine, encoded_len, engine::general_purpose::STANDARD_NO_PAD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _, ser::Error as _};

    const MAX_FLOATS: usize = 16;
    const MAX_BYTES: usize = 4 * MAX_FLOATS;
    const ENCODE_BYTES: usize = MAX_BYTES.div_ceil(3) * 4;
    const DECODE_BYTES: usize = MAX_BYTES + 2;

    pub fn serialize<S: Serializer, const N: usize>(
        values: &[f32; N],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        write(values, serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        deserializer: D,
    ) -> Result<[f32; N], D::Error> {
        let mut values = [0.0; N];
        read(deserializer, &mut values)?;
        Ok(values)
    }

    pub(super) fn write<S: Serializer>(values: &[f32], serializer: S) -> Result<S::Ok, S::Error> {
        let mut bytes = [[0; 4]; MAX_FLOATS];
        let words = bytes
            .get_mut(..values.len())
            .ok_or_else(|| S::Error::custom("слишком много упакованных значений"))?;
        for (word, value) in words.iter_mut().zip(values) {
            *word = value.to_le_bytes();
        }
        let mut text = [0; ENCODE_BYTES];
        let encoded = STANDARD_NO_PAD
            .encode_slice(words.as_flattened(), &mut text)
            .map_err(S::Error::custom)?;
        serializer.serialize_str(std::str::from_utf8(&text[..encoded]).map_err(S::Error::custom)?)
    }

    pub(super) fn read<'de, D: Deserializer<'de>>(
        deserializer: D,
        values: &mut [f32],
    ) -> Result<(), D::Error> {
        let text = String::deserialize(deserializer)?;
        let expected = values.len() * 4;
        if expected > MAX_BYTES || encoded_len(expected, false) != Some(text.len()) {
            return Err(D::Error::custom("неверная длина упакованных значений"));
        }
        let mut bytes = [0; DECODE_BYTES];
        let decoded = STANDARD_NO_PAD
            .decode_slice(text.as_bytes(), &mut bytes)
            .map_err(D::Error::custom)?;
        if decoded != expected {
            return Err(D::Error::custom("неверный размер упакованных значений"));
        }
        let (words, _) = bytes[..decoded].as_chunks::<4>();
        for (value, word) in values.iter_mut().zip(words) {
            *value = f32::from_le_bytes(*word);
        }
        Ok(())
    }
}

mod vehicle_pose_wire {
    use super::float_wire;
    use crate::SurfacePose;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(pose: &SurfacePose, serializer: S) -> Result<S::Ok, S::Error> {
        let [x, y, z] = pose.position;
        let [rx, ry, rz, rw] = pose.rotation;
        float_wire::serialize(&[x, y, z, rx, ry, rz, rw], serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SurfacePose, D::Error> {
        let [x, y, z, rx, ry, rz, rw] = float_wire::deserialize(deserializer)?;
        Ok(SurfacePose {
            position: [x, y, z],
            rotation: [rx, ry, rz, rw],
        })
    }
}

mod wheel_wire {
    use super::{VehicleWheelPose, float_wire};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    struct Packed<const N: usize>([VehicleWheelPose; N]);

    pub fn serialize<S: Serializer, const N: usize>(
        wheels: &[VehicleWheelPose; N],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Packed(*wheels).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        deserializer: D,
    ) -> Result<[VehicleWheelPose; N], D::Error> {
        Packed::deserialize(deserializer).map(|packed| packed.0)
    }

    impl<const N: usize> Serialize for Packed<N> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            float_wire::write(self.0.map(<[f32; 4]>::from).as_flattened(), serializer)
        }
    }

    impl<'de, const N: usize> Deserialize<'de> for Packed<N> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let mut values = [[0.0; 4]; N];
            float_wire::read(deserializer, values.as_flattened_mut())?;
            Ok(Self(values.map(VehicleWheelPose::from)))
        }
    }

    pub(super) mod optional {
        use super::{Deserialize, Deserializer, Packed, Serializer, VehicleWheelPose};

        pub fn serialize<S: Serializer, const N: usize>(
            wheels: &Option<[VehicleWheelPose; N]>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match wheels {
                Some(poses) => serializer.serialize_some(&Packed(*poses)),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
            deserializer: D,
        ) -> Result<Option<[VehicleWheelPose; N]>, D::Error> {
            Option::<Packed<N>>::deserialize(deserializer)
                .map(|packed| packed.map(|packed| packed.0))
        }
    }
}

impl Validate for VehicleSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.pose.validate()?;
        for wheel in self
            .wheels
            .iter()
            .chain(self.middle_wheels.iter().flatten())
            .chain(self.front_middle_wheels.iter().flatten())
        {
            wheel.validate()?;
        }
        if self
            .middle_wheels
            .iter()
            .flatten()
            .any(|wheel| wheel.steer != 0.0)
        {
            return Err(ProtocolError::InvalidInput("поворот колеса среднего моста"));
        }
        if self.front_middle_wheels.is_some() && self.middle_wheels.is_none() {
            return Err(ProtocolError::InvalidInput(
                "отсутствует задний средний мост",
            ));
        }
        validate_vehicle_parts(&self.parts)?;
        if !vehicle_identifier(&self.model)
            || !vehicle_digest(&self.model_sha256)
            || self.panels.0 > 0x7f
            || !self.lights.valid()
            || !self.cabin.valid()
            || !valid_plate(&self.plate)
            || !self.velocity.iter().all(|value| value.is_finite())
            || (self.occupants[0].is_some() && self.occupants[0] == self.occupants[1])
        {
            return Err(ProtocolError::InvalidInput("состояние транспорта"));
        }
        Ok(())
    }
}

/// Weather and sunlight at the authoritative snapshot tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtmosphereSnapshot {
    /// Unit direction from the ground to the sun (east, up, south).
    #[serde(rename = "s")]
    pub sun_direction: [f32; 3],
    /// Cloud cover, between zero and one.
    #[serde(rename = "c")]
    pub cloud: f32,
    /// Relative humidity, between zero and one.
    #[serde(rename = "h")]
    pub humidity: f32,
    /// Distance at which weather obscures objects, in metres.
    #[serde(rename = "v")]
    pub visibility_m: f32,
}

impl Validate for AtmosphereSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        let norm_sq = self.sun_direction.into_iter().map(|x| x * x).sum::<f32>();
        if !(0.9999..=1.0001).contains(&norm_sq)
            || !(0.0..=1.0).contains(&self.cloud)
            || !(0.0..=1.0).contains(&self.humidity)
            || !(20.0..=32_000.0).contains(&self.visibility_m)
        {
            return Err(ProtocolError::InvalidInput("атмосфера"));
        }
        Ok(())
    }
}

/// A fixed-step authoritative snapshot; clients only interpolate received snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    /// Applied appearance choices for menus; no render assets enter the server world.
    pub skin_catalog: Option<crate::skins::SkinCatalog>,
    /// Number of completed 60 Hz simulation steps.
    pub tick: u64,
    /// World seed used by the simulation's deterministic RNG.
    pub seed: u64,
    /// Authoritative time in [0, 24).
    pub time_hour: f32,
    /// Optional for clients and servers using the earlier snapshot layout.
    #[serde(default, rename = "atm", skip_serializing_if = "Option::is_none")]
    pub atmosphere: Option<AtmosphereSnapshot>,
    /// Current server-accepted paths for bounded mid-height arena obstacles.
    #[serde(default, rename = "rt", skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<crate::RouteTraversal>,
    /// Replicated characters in stable ID order.
    pub players: Vec<PlayerSnapshot>,
    /// Replicated stock vehicles in stable ID order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vehicles: Vec<VehicleSnapshot>,
    /// Running engines from the same authoritative tick, indexed into vehicles above.
    #[serde(
        default,
        rename = "e",
        skip_serializing_if = "Vec::is_empty",
        with = "engine_samples"
    )]
    pub vehicle_engines: Vec<VehicleEngineSample>,
    /// Authoritative local seated player's instruments, indexed into vehicles above.
    #[serde(
        default,
        rename = "i",
        skip_serializing_if = "Option::is_none",
        with = "vehicle_instruments"
    )]
    pub vehicle_instruments: Option<VehicleInstruments>,
    /// Bounded development-ground geometry; city chunks use their own streaming pipeline.
    pub arena: Option<crate::arena::ArenaDefinition>,
    /// Actual bounded collider geometry and poses at this snapshot's tick.
    pub surfaces: Vec<crate::SurfaceSnapshot>,
}

impl Validate for WorldSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        if let Some(catalog) = &self.skin_catalog {
            catalog.validate()?;
            if self
                .players
                .iter()
                .any(|player| catalog.find(player.skin).is_none())
            {
                return Err(ProtocolError::InvalidInput("скин вне серверного каталога"));
            }
        }
        if !self.time_hour.is_finite() || !(0.0..24.0).contains(&self.time_hour) {
            return Err(ProtocolError::InvalidInput("время суток"));
        }
        if let Some(atmosphere) = self.atmosphere {
            atmosphere.validate()?;
        }
        for player in &self.players {
            player.validate()?;
            if player.motion.is_some_and(|motion| motion.tick > self.tick) {
                return Err(ProtocolError::InvalidInput(
                    "переход персонажа из будущего шага",
                ));
            }
        }
        if let Some(arena) = &self.arena {
            arena.validate()?;
        }
        if self.vehicles.len() > MAX_WORLD_VEHICLES
            || self
                .vehicles
                .windows(2)
                .any(|pair| pair[0].id >= pair[1].id)
            || self
                .vehicles
                .iter()
                .any(|vehicle| self.players.iter().any(|p| p.identity.entity == vehicle.id))
        {
            return Err(ProtocolError::InvalidInput("идентичности транспорта"));
        }
        self.vehicles.iter().try_for_each(Validate::validate)?;
        engine_samples::validate(
            &self.vehicle_engines,
            self.vehicles.len(),
            !self.players.is_empty(),
        )?;
        vehicle_instruments::validate(self.vehicle_instruments, &self.vehicles)?;
        let mut seated = std::collections::BTreeSet::new();
        for occupant in self
            .vehicles
            .iter()
            .flat_map(|vehicle| vehicle.occupants)
            .flatten()
        {
            if !seated.insert(occupant)
                || !self
                    .players
                    .iter()
                    .any(|player| player.identity.player == occupant)
            {
                return Err(ProtocolError::InvalidInput("места в транспорте"));
            }
        }
        crate::surfaces::validate_world_surfaces(self)?;
        Ok(())
    }
}

/// Presentation category of a server-generated chat event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    /// Ordinary in-character speech.
    Speech,
    /// Increased hearing radius.
    Shout,
    /// Reduced hearing radius.
    Whisper,
    /// Character action (/me).
    Action,
    /// Environment description (/do).
    Description,
    /// Seeded attempt result (/try).
    Attempt,
    /// Out-of-character speech (/b).
    OutOfCharacter,
    /// System or developer response.
    System,
}

/// Authoritative simulation time attached to presentation events.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventTime {
    /// Server tick when the event was produced.
    pub tick: u64,
    /// Server clock hour, finite and in [0,24).
    pub time_hour: f32,
}
impl Validate for EventTime {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.time_hour.is_finite() && (0.0..24.0).contains(&self.time_hour) {
            Ok(())
        } else {
            Err(ProtocolError::InvalidInput("время события"))
        }
    }
}

/// Hearing metadata is selected by the server; a client cannot extend its audience.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatAudience {
    /// Authoritative source position in metres.
    pub origin: [f32; 3],
    /// Inclusive hearing radius, greater than zero through the protocol limit.
    pub radius: f32,
}
impl Validate for ChatAudience {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.origin.iter().all(|value| value.is_finite())
            && self.radius.is_finite()
            && self.radius > 0.0
            && self.radius <= MAX_HEARING_RADIUS_METERS
        {
            Ok(())
        } else {
            Err(ProtocolError::InvalidInput("область слышимости"))
        }
    }
}

/// A chat line's authoritative timestamp and optional local audience.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatMetadata {
    /// Event creation time.
    pub time: EventTime,
    /// Local speech has an audience; server system messages are connection-local.
    pub audience: Option<ChatAudience>,
}
impl Validate for ChatMetadata {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.time.validate()?;
        if let Some(audience) = self.audience {
            audience.validate()?;
        }
        Ok(())
    }
}

/// Authored character gestures. The server never forwards arbitrary clip paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gesture {
    /// Greet another player.
    Wave,
    /// Sit down.
    Sit,
    /// Lie down.
    Lie,
    /// Raise both hands.
    HandsUp,
    /// Dance in place.
    Dance,
    /// Lean at rest.
    Lean,
    /// Fold the arms across the chest.
    FoldArms,
    /// Use the conversation animation.
    Talk,
    /// Speak on a phone.
    Phone,
    /// Nod in agreement.
    Nod,
}

/// Server-authorized connection-local effects executed only by the presentation layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientUiEffect {
    /// Clear rendered chat history while preserving pending command receipts.
    ClearChat,
    /// Toggle the actual frame-rate overlay.
    ToggleFps,
    /// Open or close the video recording window.
    ToggleVideo,
    /// Open or close the screenshot window without capturing an image yet.
    ToggleScreenshot,
    /// Enter or leave the privileged, presentation-only free camera.
    ToggleFreeCamera,
    /// Show or hide measured character and vehicle data.
    TogglePhysicsInfo,
    /// Start a gesture selected from the server's catalogue.
    PlayGesture(Gesture),
    /// Release the animation override and resume normal locomotion.
    StopGesture,
    /// Browse the current character's available animation clips.
    OpenAnimationTest,
}

/// Events that are outputs of authoritative simulation, not client RPC execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum GameEvent {
    /// Reliable physical change; snapshots additionally retain its latest identity.
    MotionTransition {
        /// Character network entity whose capsule produced the change.
        entity: NetId,
        /// Numbered physical event with its authoritative timestamp.
        transition: MotionTransition,
    },
    /// A formatted speech/system line visible to this connection.
    ChatLine {
        /// Optional sender; system lines have no player owner.
        sender: Option<PlayerId>,
        /// Speech or response category.
        kind: ChatKind,
        /// Validated display body.
        text: String,
        /// Authoritative timestamp and hearing area.
        metadata: ChatMetadata,
    },
    /// A command acknowledgement correlated to its request.
    CommandReply {
        /// Original client request number.
        request_id: u64,
        /// Whether authoritative execution succeeded.
        success: bool,
        /// Human-readable Russian response.
        text: String,
        /// Whether this reply should be appended to visible chat history.
        visible: bool,
        /// Creation time, independent from client frame timing.
        time: EventTime,
    },
    /// A synchronized speech gesture caused by an accepted message.
    SpeechGesture {
        /// Character to animate.
        character: CharacterId,
        /// Duration in authoritative fixed ticks.
        duration_ticks: u32,
        /// Authoritative start tick for synchronized playback.
        start_tick: u64,
    },
    /// A command's connection-local presentation result.
    UiEffect {
        /// The explicitly enumerated presentation operation.
        effect: ClientUiEffect,
    },
    /// Authoritative weapon, projectile and training-dummy output.
    Weapon(WeaponEvent),
    /// Authoritative damage of one vehicle after a change.
    VehicleDamage(VehicleDamageState),
}

/// Messages produced by the authoritative server endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Handshake result with server-assigned authority.
    Connected(PlayerIdentity),
    /// Complete appearance catalog, sent reliably at join or when definitions change.
    SkinCatalog(crate::skins::SkinCatalog),
    /// State snapshot for interpolation.
    Snapshot(WorldSnapshot),
    /// Periodic weather and material layers from one fixed simulation step.
    Climate(ClimateFrame),
    /// Full replacement of the small interactive object set at one authoritative tick.
    Objects {
        /// Simulation time of the object poses.
        tick: u64,
        /// Ground, carried, seated and cargo relationships in world coordinates.
        objects: Vec<oren_interact::Object>,
    },
    /// Presentation/event-bus output.
    Event(GameEvent),
    /// Reliable preparation or terminal result of a map transfer.
    MapTravel(MapTravelReply),
    /// An orderly disconnect or rejection reason.
    Disconnected {
        /// Human-readable reason, bounded to one packet.
        reason: String,
    },
}

impl Validate for GameEvent {
    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::MotionTransition { transition, .. } => transition.validate(),
            Self::ChatLine {
                sender,
                kind,
                text,
                metadata,
            } => {
                valid_text(text, MAX_SERVER_TEXT_CHARACTERS)?;
                metadata.validate()?;
                if (*kind == ChatKind::System && sender.is_none() && metadata.audience.is_none())
                    || (*kind != ChatKind::System
                        && sender.is_some()
                        && metadata.audience.is_some())
                {
                    Ok(())
                } else {
                    Err(ProtocolError::InvalidInput(
                        "отправитель и область сообщения",
                    ))
                }
            }
            Self::CommandReply { text, time, .. } => {
                valid_text(text, MAX_SERVER_TEXT_CHARACTERS)?;
                time.validate()?;
                Ok(())
            }
            Self::SpeechGesture { duration_ticks, .. }
                if *duration_ticks == 0 || *duration_ticks > 60 * 60 =>
            {
                Err(ProtocolError::InvalidInput("длительность жеста"))
            }
            Self::SpeechGesture { .. } => Ok(()),
            Self::UiEffect { .. } => Ok(()),
            Self::Weapon(event) => event.validate(),
            Self::VehicleDamage(state) => state.validate(),
        }
    }
}

impl Validate for ServerMessage {
    fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Connected(identity) => valid_text(&identity.name, 32),
            Self::SkinCatalog(catalog) => catalog.validate(),
            Self::Snapshot(snapshot) => snapshot.validate(),
            Self::Climate(frame) => frame.validate(),
            Self::Objects { tick, objects } => {
                if *tick > 0 && oren_interact::validate(objects) {
                    Ok(())
                } else {
                    Err(ProtocolError::InvalidInput("состояние предметов"))
                }
            }
            Self::Event(event) => event.validate(),
            Self::MapTravel(reply) => reply.validate(),
            Self::Disconnected { reason } => valid_text(reason, MAX_SERVER_TEXT_CHARACTERS),
        }
    }
}
