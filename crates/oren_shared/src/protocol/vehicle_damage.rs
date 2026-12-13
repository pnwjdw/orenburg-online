//! Authoritative vehicle damage (§8): parts and assemblies, never a single
//! "vehicle health". The simulation owns it; clients rebuild dents, broken
//! glass and lights, smoke and sounds from these states, so every player sees
//! the same car.
use super::{ProtocolError, Validate};
use crate::NetId;
use serde::{Deserialize, Serialize};

/// Most dents kept per vehicle; older ones merge into the nearest.
pub const MAX_DENTS: usize = 48;
/// Body parts with their own strength, in wire order: the four doors, hood
/// and trunk as in `VehiclePanel`, then front and rear bumpers.
pub const DAMAGE_PARTS: usize = 8;
/// Windows: windscreen, rear window, left side, right side.
pub const DAMAGE_GLASS: usize = 4;

/// One dent in the body, in the vehicle's root frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VehicleDent {
    /// Centre of the dent on the body surface, metres.
    pub point: [f32; 3],
    /// Inward direction of the deformation (unit).
    pub direction: [f32; 3],
    /// Depth at the centre, metres.
    pub depth: f32,
    /// Radius of influence, metres.
    pub radius: f32,
}

/// What a single impact did, for sounds and particles at that moment.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VehicleImpactNote {
    /// Contact point in the root frame.
    pub point: [f32; 3],
    /// Impact severity, change of speed in metres per second.
    pub severity: f32,
    /// A window broke now.
    pub glass_broke: bool,
    /// A tyre burst now.
    pub tire_burst: bool,
    /// A part came off now.
    pub part_detached: bool,
    /// Caused by a bullet rather than a collision.
    pub bullet: bool,
}

/// Complete damage of one vehicle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VehicleDamageState {
    /// Vehicle identity, as in `VehicleSnapshot::id`.
    pub vehicle: NetId,
    /// Increases with every change.
    pub revision: u32,
    /// Engine condition 0..=1000 (below 400 white smoke and less power,
    /// below 250 black smoke, the engine stops and will not start).
    pub engine: u16,
    /// Radiator condition 0..=100 (low values overheat and steam).
    pub radiator: u8,
    /// Part strength 0..=100 (0 = detached), see [`DAMAGE_PARTS`].
    pub parts: [u8; DAMAGE_PARTS],
    /// Window condition 0..=100 (below 70 cracked, 0 broken).
    pub glass: [u8; DAMAGE_GLASS],
    /// Broken lights, bits: front left, front right, rear left, rear right.
    pub lights: u8,
    /// Punctured tyres, bit per wheel in chassis order.
    pub tires: u8,
    /// Steering pull from bent suspension, milliradians (positive = right).
    pub pull_mrad: i16,
    /// Dents to build, at most [`MAX_DENTS`].
    pub dents: Vec<VehicleDent>,
    /// The impact that produced this revision, if any.
    pub impact: Option<VehicleImpactNote>,
}

impl VehicleDamageState {
    /// A car straight from the factory.
    pub fn intact(vehicle: NetId) -> Self {
        Self {
            vehicle,
            revision: 0,
            engine: 1000,
            radiator: 100,
            parts: [100; DAMAGE_PARTS],
            glass: [100; DAMAGE_GLASS],
            lights: 0,
            tires: 0,
            pull_mrad: 0,
            dents: Vec::new(),
            impact: None,
        }
    }

    /// Light `index` (0..4) is broken and must not shine.
    pub fn light_broken(&self, index: usize) -> bool {
        index < 4 && self.lights & (1 << index) != 0
    }

    /// Tyre `index` is punctured.
    pub fn tire_punctured(&self, index: usize) -> bool {
        index < 8 && self.tires & (1 << index) != 0
    }
}

fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= 1.0e4)
}

impl Validate for VehicleDamageState {
    fn validate(&self) -> Result<(), ProtocolError> {
        let ok = self.engine <= 1000
            && self.radiator <= 100
            && self.parts.iter().all(|part| *part <= 100)
            && self.glass.iter().all(|pane| *pane <= 100)
            && self.lights < 16
            && self.pull_mrad.abs() <= 200
            && self.dents.len() <= MAX_DENTS
            && self.dents.iter().all(|dent| {
                finite(&dent.point)
                    && finite(&dent.direction)
                    && dent.depth.is_finite()
                    && (0.0..=0.5).contains(&dent.depth)
                    && dent.radius.is_finite()
                    && (0.0..=2.0).contains(&dent.radius)
            })
            && self.impact.is_none_or(|impact| {
                finite(&impact.point)
                    && impact.severity.is_finite()
                    && (0.0..=200.0).contains(&impact.severity)
            });
        if ok {
            Ok(())
        } else {
            Err(ProtocolError::InvalidInput("повреждения машины"))
        }
    }
}
