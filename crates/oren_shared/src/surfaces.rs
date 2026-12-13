//! Bounded authoritative collision geometry and support-local contact coordinates.

use crate::{NetId, ProtocolError, Validate, WorldSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod cargo_bed;
pub use cargo_bed::CargoBedHull;

/// Maximum number of replicated development-ground colliders.
pub const MAX_SURFACES: usize = 32;

/// Stable collider identity and a nonzero geometry/discontinuity revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceKey {
    /// Server-allocated identity; removed colliders never reuse it.
    pub id: NetId,
    /// Changes when geometry or a discontinuous pose changes, not during normal motion.
    pub revision: u64,
}

/// Rigid collider pose, without scale; dimensions belong to the shape.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfacePose {
    /// World centre in metres.
    pub position: [f32; 3],
    /// Unit quaternion in x, y, z, w order.
    pub rotation: [f32; 4],
}

/// Supported authoritative collision shapes; dimensions are full extents.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum SurfaceShape {
    /// A solid box in the collider's local coordinate system.
    Cuboid {
        /// Full positive dimensions in metres, before rotation.
        size: [f32; 3],
    },
    /// The compound hull of a pickup with an open interior cargo floor.
    Bed(CargoBedHull),
}

/// A box contained in the shape, expressed in the shape's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceBox {
    /// Offset in metres from the shape's origin.
    pub center: [f32; 3],
    /// Full dimensions in metres.
    pub size: [f32; 3],
}

impl SurfaceBox {
    fn from_bounds(low: [f32; 3], high: [f32; 3]) -> Self {
        Self {
            center: std::array::from_fn(|axis| (low[axis] + high[axis]) * 0.5),
            size: std::array::from_fn(|axis| high[axis] - low[axis]),
        }
    }
}

impl SurfaceShape {
    /// The full dimensions of the enclosing box, for broad-phase bounds.
    pub fn outer_size(self) -> [f32; 3] {
        match self {
            Self::Cuboid { size } => size,
            Self::Bed(hull) => hull.outer_size(),
        }
    }

    /// The dimensions of an actual solid box, when the shape has no openings.
    pub fn cuboid_size(self) -> Option<[f32; 3]> {
        match self {
            Self::Cuboid { size } => Some(size),
            Self::Bed(_) => None,
        }
    }

    /// Solid boxes making up the shape, with their original local offsets.
    pub fn boxes(self) -> impl Iterator<Item = SurfaceBox> {
        let (cuboid, bed) = match self {
            Self::Cuboid { size } => (
                Some(SurfaceBox {
                    center: [0.0; 3],
                    size,
                }),
                None,
            ),
            Self::Bed(hull) => (None, Some(hull.boxes())),
        };
        cuboid.into_iter().chain(bed.into_iter().flatten())
    }
}

/// One actual server collider, published at its enclosing world snapshot tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceSnapshot {
    /// Stable identity and revision of this collider.
    pub key: SurfaceKey,
    /// Unique editable arena identifier, separate from network identity.
    pub data_name: String,
    /// Actual collision geometry.
    pub shape: SurfaceShape,
    /// Actual physical collider pose at the snapshot tick.
    pub pose: SurfacePose,
}

/// A verified physical contact attached to a collider's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceContact {
    /// Collider and revision owning this contact.
    pub key: SurfaceKey,
    /// Contact point in the collider's local coordinate system, in metres.
    pub local_point: [f32; 3],
    /// Unit outward normal in the collider's local coordinate system.
    pub local_normal: [f32; 3],
}

/// One shared interpolation bracket for characters, surfaces, and presentation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceSampleStamp {
    /// Earlier authoritative simulation tick, or the only available tick.
    pub older_tick: u64,
    /// Latest accepted authoritative simulation tick.
    pub newer_tick: u64,
    /// Fraction of this bracket in [0, 1]; a single snapshot uses exactly 1.
    pub alpha: f64,
}

impl Validate for SurfaceKey {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.revision == 0 {
            return Err(ProtocolError::InvalidInput("нулевая ревизия поверхности"));
        }
        Ok(())
    }
}

impl Validate for SurfacePose {
    fn validate(&self) -> Result<(), ProtocolError> {
        if !is_world_position(self.position) || !unit(&self.rotation) {
            return Err(ProtocolError::InvalidInput("поза поверхности"));
        }
        Ok(())
    }
}

/// Validate a world-space position for the projected city and its offshore margin.
/// The horizontal envelope covers the 25 km source cutout. Altitude keeps the
/// existing surface-pose limit. This does not verify a particular map tile.
pub fn is_world_position([x, y, z]: [f32; 3]) -> bool {
    bounded(&[x, z], 32_768.0) && bounded(&[y], 1_024.0)
}

impl Validate for SurfaceShape {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.cuboid_size().is_some_and(|size| {
            !size
                .iter()
                .all(|v| v.is_finite() && (0.005..=512.0).contains(v))
        }) {
            return Err(ProtocolError::InvalidInput("размер поверхности"));
        }
        Ok(())
    }
}

impl Validate for SurfaceSnapshot {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.key.validate()?;
        self.shape.validate()?;
        self.pose.validate()?;
        if self.data_name.is_empty()
            || self.data_name.len() > 48
            || !self
                .data_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err(ProtocolError::InvalidInput("имя поверхности"));
        }
        Ok(())
    }
}

impl Validate for SurfaceContact {
    fn validate(&self) -> Result<(), ProtocolError> {
        self.key.validate()?;
        if !bounded(&self.local_point, 1024.0) || !unit(&self.local_normal) {
            return Err(ProtocolError::InvalidInput("локальный контакт поверхности"));
        }
        Ok(())
    }
}

impl Validate for SurfaceSampleStamp {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.older_tick > self.newer_tick
            || !self.alpha.is_finite()
            || !(0.0..=1.0).contains(&self.alpha)
            || (self.older_tick == self.newer_tick && self.alpha != 1.0)
        {
            return Err(ProtocolError::InvalidInput(
                "время интерполяции поверхностей",
            ));
        }
        Ok(())
    }
}

fn bounded<const N: usize>(values: &[f32; N], maximum: f32) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= maximum)
}

fn unit<const N: usize>(values: &[f32; N]) -> bool {
    values.iter().all(|v| v.is_finite())
        && (values.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() - 1.0).abs() <= 0.001
}

impl SurfacePose {
    /// Transform a finite collider-local point into world space after pose validation.
    pub fn world_point(&self, local: [f32; 3]) -> Result<[f32; 3], ProtocolError> {
        self.validate()?;
        let local = finite_vector(local)?;
        let rotated = self.rotate(local, false);
        finite_result(std::array::from_fn(|i| {
            rotated[i] + f64::from(self.position[i])
        }))
    }

    /// Transform a finite world point into collider-local space after pose validation.
    pub fn local_point(&self, world: [f32; 3]) -> Result<[f32; 3], ProtocolError> {
        self.validate()?;
        let world = finite_vector(world)?;
        let relative = std::array::from_fn(|i| world[i] - f64::from(self.position[i]));
        finite_result(self.rotate(relative, true))
    }

    /// Rotate a validated unit local normal into world space, without translation.
    pub fn world_normal(&self, local: [f32; 3]) -> Result<[f32; 3], ProtocolError> {
        self.normal(local, false)
    }

    /// Rotate a validated unit world normal into local space, without translation.
    pub fn local_normal(&self, world: [f32; 3]) -> Result<[f32; 3], ProtocolError> {
        self.normal(world, true)
    }

    fn normal(&self, normal: [f32; 3], inverse: bool) -> Result<[f32; 3], ProtocolError> {
        self.validate()?;
        if !unit(&normal) {
            return Err(ProtocolError::InvalidInput("нормаль поверхности"));
        }
        let normal = normal.map(f64::from);
        let length = normal.iter().map(|v| v * v).sum::<f64>().sqrt();
        finite_result(self.rotate(normal.map(|v| v / length), inverse))
    }

    fn rotate(&self, vector: [f64; 3], inverse: bool) -> [f64; 3] {
        // Normalize accepted f32 quaternion rounding once in f64. The inverse
        // uses conjugation of that same unit quaternion, never a second pose.
        let length = self
            .rotation
            .iter()
            .map(|v| f64::from(*v).powi(2))
            .sum::<f64>()
            .sqrt();
        let sign = if inverse { -1.0 } else { 1.0 };
        let axis = std::array::from_fn(|i| sign * f64::from(self.rotation[i]) / length);
        let w = f64::from(self.rotation[3]) / length;
        let first = cross(axis, vector).map(|v| v * 2.0);
        let second = cross(axis, first);
        std::array::from_fn(|i| vector[i] + w * first[i] + second[i])
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn finite_vector(vector: [f32; 3]) -> Result<[f64; 3], ProtocolError> {
    if vector.iter().any(|v| !v.is_finite()) {
        return Err(ProtocolError::InvalidInput("координаты поверхности"));
    }
    Ok(vector.map(f64::from))
}

fn finite_result(vector: [f64; 3]) -> Result<[f32; 3], ProtocolError> {
    let result = vector.map(|v| v as f32);
    if result.iter().any(|v| !v.is_finite()) {
        return Err(ProtocolError::InvalidInput(
            "переполнение координат поверхности",
        ));
    }
    Ok(result)
}

pub(crate) fn validate_world_surfaces(world: &WorldSnapshot) -> Result<(), ProtocolError> {
    if world.surfaces.len() > MAX_SURFACES + world.vehicles.len() {
        return Err(ProtocolError::InvalidInput("число поверхностей"));
    }
    let mut surfaces = BTreeMap::new();
    let mut names = BTreeSet::new();
    for surface in &world.surfaces {
        surface.validate()?;
        if world.arena.is_some() && !bounded(&surface.pose.position, 1_024.0) {
            return Err(ProtocolError::InvalidInput("поза поверхности площадки"));
        }
        if matches!(surface.shape, SurfaceShape::Bed(_))
            && world
                .vehicles
                .binary_search_by_key(&surface.key.id, |vehicle| vehicle.id)
                .is_err()
        {
            return Err(ProtocolError::InvalidInput("кузов без машины"));
        }
        if surfaces.insert(surface.key.id, surface).is_some()
            || !names.insert(surface.data_name.as_str())
            || world
                .players
                .iter()
                .any(|p| p.identity.entity == surface.key.id)
        {
            return Err(ProtocolError::InvalidInput(
                "повторная идентичность поверхности",
            ));
        }
    }
    for vehicle in &world.vehicles {
        if !surfaces.get(&vehicle.id).is_some_and(|surface| {
            surface.data_name == format!("vehicle_{}", vehicle.id.get())
                && surface.pose.rotation == vehicle.pose.rotation
                && (!matches!(surface.shape, SurfaceShape::Bed(hull) if hull.tailgate_open())
                    || vehicle.panels.open(crate::VehiclePanel::Trunk))
        }) {
            return Err(ProtocolError::InvalidInput(
                "коллайдер транспорта отсутствует",
            ));
        }
    }
    if let Some(arena) = &world.arena
        && (arena.boxes.len() + world.vehicles.len() != world.surfaces.len()
            || arena.boxes.iter().any(|body| {
                !world.surfaces.iter().any(|surface| {
                    surface.data_name == body.name
                        && surface.shape == SurfaceShape::Cuboid { size: body.size }
                        && world
                            .vehicles
                            .binary_search_by_key(&surface.key.id, |vehicle| vehicle.id)
                            .is_err()
                })
            }))
    {
        return Err(ProtocolError::InvalidInput(
            "поверхности не соответствуют площадке",
        ));
    }
    crate::route_traversal::validate_routes(world, &surfaces)?;
    for player in &world.players {
        if let Some(ledge) = player.low_ledge {
            let edge = ledge.edge;
            let Some(surface) = surfaces.get(&edge.key.id).filter(|s| s.key == edge.key) else {
                return Err(ProtocolError::InvalidInput(
                    "кромка отсутствующей поверхности",
                ));
            };
            let size = surface
                .shape
                .cuboid_size()
                .ok_or(ProtocolError::InvalidInput(
                    "геометрия кромки низкого уступа",
                ))?;
            let point = edge.local_point;
            let normal = edge.local_normal;
            let [x, y, z] = size.map(|value| value * 0.5);
            let on_x = (normal[0].abs() - 1.0).abs() <= 0.0001
                && normal[2].abs() <= 0.0001
                && (point[0] - normal[0].signum() * x).abs() <= 0.001;
            let on_z = (normal[2].abs() - 1.0).abs() <= 0.0001
                && normal[0].abs() <= 0.0001
                && (point[2] - normal[2].signum() * z).abs() <= 0.001;
            if normal[1].abs() > 0.0001
                || surface.pose.world_normal([0.0, 1.0, 0.0])?[1] < 0.999_999
                || (point[1] - y).abs() > 0.001
                || point[0].abs() > x + 0.001
                || point[2].abs() > z + 0.001
                || !(on_x || on_z)
                || world
                    .vehicles
                    .binary_search_by_key(&edge.key.id, |vehicle| vehicle.id)
                    .is_ok()
            {
                return Err(ProtocolError::InvalidInput(
                    "геометрия кромки низкого уступа",
                ));
            }
        }
        let Some(support) = &player.ground_support else {
            continue;
        };
        let Some(contact) = support.surface else {
            if world.surfaces.is_empty() {
                continue;
            }
            return Err(ProtocolError::InvalidInput(
                "опора без идентификатора поверхности",
            ));
        };
        let Some(surface) = surfaces
            .get(&contact.key.id)
            .filter(|s| s.key == contact.key)
        else {
            return Err(ProtocolError::InvalidInput(
                "контакт с отсутствующей поверхностью",
            ));
        };
        let point = surface.pose.world_point(contact.local_point)?;
        let normal = surface.pose.world_normal(contact.local_normal)?;
        if (0..3).any(|i| {
            (f64::from(point[i]) - f64::from(support.point[i])).abs() > 0.001
                || (f64::from(normal[i]) - f64::from(support.normal[i])).abs() > 0.0001
        }) {
            return Err(ProtocolError::InvalidInput(
                "локальная и мировая опоры различаются",
            ));
        }
    }
    Ok(())
}
