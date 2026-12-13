//! Renderer-independent stock chassis definitions extracted from installed GLBs.

use crate::{CatalogError, Handling, VehicleId, invalid, parse};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Two additional wheel mounts named by the original GLB.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuxiliaryGeometry {
    /// Measured pivots in left, right order.
    pub wheel_centres: [[f32; 3]; 2],
    /// Measured distances from the shaft to the bottom of each original tire.
    pub wheel_radii_m: [f32; 2],
}

/// Numeric contract for one stock vehicle and the exact visual asset it fits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockChassis {
    /// Stable catalogue ID.
    pub id: VehicleId,
    /// SHA-256 of the installed stock GLB.
    pub model_sha256: String,
    /// Measured left/right front and rear pivots, in ground-centred metres.
    pub wheel_centres: [[f32; 3]; 4],
    /// World-aligned stock body minimum and maximum, excluding tire geometry.
    pub body_bounds: [[f32; 3]; 2],
    /// Original model's vehicle dynamics and acceptance targets.
    pub handling: Handling,
    /// Whether ordinary player commands can select this stock model.
    pub player_accessible: bool,
    /// Additional authored wheel meshes that still require their own axle setup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auxiliary_wheels: Vec<String>,
    /// Physical measurements are optional in older stock catalogues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auxiliary_geometry: Option<AuxiliaryGeometry>,
    /// Additional front pair on a four-axle model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_middle_geometry: Option<AuxiliaryGeometry>,
}

impl StockChassis {
    /// Accept a conventional transverse supplemental axle for driven trucks.
    /// Source models can also have two longitudinal centreline wheels.
    pub fn tandem_axle(&self) -> Option<AuxiliaryGeometry> {
        self.auxiliary_geometry.filter(|extra| extra.transverse())
    }

    fn validate(&self) -> Result<(), CatalogError> {
        self.handling.validate()?;
        let [fl, fr, rl, rr] = self.wheel_centres;
        let [low, high] = self.body_bounds;
        if self.model_sha256.len() != 64
            || !self
                .model_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || !self
                .wheel_centres
                .iter()
                .chain(&self.body_bounds)
                .flatten()
                .all(|x| x.is_finite() && x.abs() <= 20.0)
            || low.into_iter().zip(high).any(|(min, max)| min >= max)
            || fl[0] >= fr[0]
            || rl[0] >= rr[0]
            || fl[2] + fr[2] >= rl[2] + rr[2]
            || !(self.auxiliary_wheels.is_empty()
                || self.auxiliary_wheels == ["wheel_ml", "wheel_mr"]
                || self.auxiliary_wheels == ["wheel_ml", "wheel_mr", "wheel_mfl", "wheel_mfr"])
        {
            return Err(invalid(format!("геометрия штатного шасси {}", self.id)));
        }
        let front = (fl[2] + fr[2]) * 0.5;
        let rear = (rl[2] + rr[2]) * 0.5;
        let optional = self.auxiliary_geometry;
        if optional.is_some_and(|axle| !axle.inside(front, rear))
            || (self.auxiliary_wheels.is_empty() && optional.is_some())
            || (self.auxiliary_wheels.len() == 4) != self.front_middle_geometry.is_some()
            || self.front_middle_geometry.is_some_and(|axle| {
                !axle.transverse()
                    || self
                        .tandem_axle()
                        .is_none_or(|middle| !axle.inside(front, middle.distance()))
            })
        {
            return Err(invalid(format!(
                "дополнительная ось штатного шасси {}",
                self.id
            )));
        }
        Ok(())
    }
}

impl AuxiliaryGeometry {
    fn distance(&self) -> f32 {
        (self.wheel_centres[0][2] + self.wheel_centres[1][2]) * 0.5
    }

    fn transverse(&self) -> bool {
        let [left, right] = self.wheel_centres;
        left[0] < -0.05 && right[0] > 0.05 && (left[2] - right[2]).abs() < 0.10
    }

    fn inside(&self, front: f32, rear: f32) -> bool {
        let [left, right] = self.wheel_centres;
        self.wheel_centres
            .iter()
            .flatten()
            .all(|x| x.is_finite() && x.abs() <= 20.0)
            && self
                .wheel_radii_m
                .into_iter()
                .all(|rad| (0.1..=1.0).contains(&rad))
            && left
                .into_iter()
                .zip(right)
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                >= 0.0025
            && (front + 0.05..rear - 0.05).contains(&self.distance())
    }
}

/// Prepared set of stock configurations retained by the authoritative server.
#[derive(Debug, Clone, PartialEq)]
pub struct StockChassisCatalog {
    vehicles: BTreeMap<VehicleId, StockChassis>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u16,
    vehicles: Vec<StockChassis>,
}

impl StockChassisCatalog {
    /// Bounds and validates the complete set before publishing or loading it.
    pub fn new(vehicles: Vec<StockChassis>) -> Result<Self, CatalogError> {
        if vehicles.is_empty() || vehicles.len() > 2048 {
            return Err(invalid("размер каталога штатных шасси"));
        }
        let mut indexed = BTreeMap::new();
        for vehicle in vehicles {
            vehicle.validate()?;
            if indexed.insert(vehicle.id.clone(), vehicle).is_some() {
                return Err(invalid("повтор штатного шасси"));
            }
        }
        Ok(Self { vehicles: indexed })
    }

    /// Read the same versioned definition written by the asset builder.
    pub fn from_ron(text: &str) -> Result<Self, CatalogError> {
        let definition: Definition = parse(text)?;
        if definition.version != 1 {
            return Err(CatalogError::Version(definition.version));
        }
        Self::new(definition.vehicles)
    }

    /// Serialize all accepted entries in stable ID order.
    pub fn to_ron(&self) -> Result<String, CatalogError> {
        ron::ser::to_string(&Definition {
            version: 1,
            vehicles: self.vehicles.values().cloned().collect(),
        })
        .map_err(|error| CatalogError::Format(error.to_string()))
    }

    /// Lookup by the same ID displayed in the vehicle catalogue.
    pub fn vehicle(&self, id: &VehicleId) -> Option<&StockChassis> {
        self.vehicles.get(id)
    }

    /// All accepted entries, sorted by stock ID.
    pub fn vehicles(&self) -> impl ExactSizeIterator<Item = &StockChassis> {
        self.vehicles.values()
    }
}
