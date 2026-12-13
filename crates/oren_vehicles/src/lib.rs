//! Validated vehicle and tuning definitions, independent of rendering and physics.
//!
//! Performance numbers are acceptance targets, not simulated measurements. A
//! declared tuning fit does not prove that two meshes fit without intersections.

mod cabins;
mod cargo_beds;
mod drive_selector;
mod factory;
mod handling;
mod id;
mod panels;
pub mod physics;
mod stock_tuning;
mod tuning;

pub use cabins::{CabinCatalog, FrontSeats};
pub use cargo_beds::{CargoBedCatalog, CargoBedGeometry};
pub use drive_selector::{DriveMode, DriveSelector};
pub use factory::{AuxiliaryGeometry, StockChassis, StockChassisCatalog};
pub use handling::{AxleTorque, DriveLayout, Handling, PerformanceTargets, SteeringAxle, TireGrip};
pub use id::{FitId, MountId, PartId, VehicleId};
pub use panels::{StockHinge, reviewed_panel_clearance, reviewed_stock_hinge};
pub use stock_tuning::{StockTuning, StockTuningDefinition, VehicleFit};
pub use tuning::{InstalledPart, Loadout, LoadoutDefinition, Mount, PartDefinition, TuningSlot};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Current vehicle/tuning catalog schema.
pub const CATALOG_VERSION: u16 = 1;
/// Current installed-parts save schema.
pub const LOADOUT_VERSION: u16 = 1;
/// Maximum encoded definition accepted by either RON reader.
pub const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
/// Maximum encoded size for an original PNG embedded in a vehicle GLB.
pub const MAX_VEHICLE_PNG_BYTES: usize = 8 * 1024 * 1024;

/// Maximum embedded PNG and texture count in a stock or tuning GLB.
pub const MAX_VEHICLE_TEXTURES: usize = 64;
/// Maximum distinct vehicle definitions in a catalog.
pub const MAX_VEHICLES: usize = 256;
/// Maximum distinct tuning parts in a catalog.
pub const MAX_PARTS: usize = 4096;

/// Data rejected before it can replace an accepted catalog or fitted loadout.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// RON syntax or an unknown field/enum variant was rejected.
    #[error("Некорректное описание транспорта: {0}")]
    Format(String),
    /// The format requires an explicit migration instead of silent reinterpretation.
    #[error("Неподдерживаемая версия описания транспорта: {0}")]
    Version(u16),
    /// A finite bound, identity, reference or declared compatibility was violated.
    #[error("Некорректные данные транспорта: {0}")]
    Invalid(String),
}

pub(crate) fn invalid(message: impl Into<String>) -> CatalogError {
    CatalogError::Invalid(message.into())
}

fn label(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 96 && !value.chars().any(char::is_control)
}

/// One original vehicle definition; model/physics integration is a later stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleDefinition {
    /// Stable identifier, independent of translated display text or array order.
    pub id: VehicleId,
    /// Human-readable fictional name.
    pub name: String,
    /// Dimensions, drive layout and declared acceptance targets.
    pub handling: Handling,
    /// At most one declared mounting interface for each supported tuning slot.
    pub mounts: Vec<Mount>,
}

/// Editable and serializable catalog, validated by [`VehicleCatalog::new`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogDefinition {
    /// Must equal [`CATALOG_VERSION`].
    pub version: u16,
    /// Original vehicle definitions; duplicate IDs are rejected, never overwritten.
    pub vehicles: Vec<VehicleDefinition>,
    /// Original part definitions with explicit per-vehicle availability.
    pub parts: Vec<PartDefinition>,
}

/// Immutable accepted definitions. All cross-references were checked at construction.
#[derive(Debug)]
pub struct VehicleCatalog {
    vehicles: BTreeMap<VehicleId, VehicleDefinition>,
    parts: BTreeMap<PartId, PartDefinition>,
}

impl VehicleCatalog {
    /// Parse bounded RON and validate every definition before constructing state.
    pub fn from_ron(text: &str) -> Result<Self, CatalogError> {
        Self::new(parse(text)?)
    }

    /// Validate an entire replacement without mutating an existing catalog.
    pub fn new(definition: CatalogDefinition) -> Result<Self, CatalogError> {
        if definition.version != CATALOG_VERSION {
            return Err(CatalogError::Version(definition.version));
        }
        if definition.vehicles.is_empty()
            || definition.vehicles.len() > MAX_VEHICLES
            || definition.parts.len() > MAX_PARTS
        {
            return Err(invalid("превышен размер каталога или нет автомобилей"));
        }
        let mut vehicles = BTreeMap::new();
        for vehicle in definition.vehicles {
            if !label(&vehicle.name) || vehicle.mounts.len() > TuningSlot::ALL.len() {
                return Err(invalid(format!(
                    "название или точки крепления {}",
                    vehicle.id
                )));
            }
            vehicle.handling.validate()?;
            let mut slots = BTreeSet::new();
            let mut mounts = BTreeSet::new();
            for mount in &vehicle.mounts {
                if !slots.insert(mount.slot) || !mounts.insert(&mount.id) {
                    return Err(invalid(format!("повтор крепления {}", vehicle.id)));
                }
            }
            if vehicles.insert(vehicle.id.clone(), vehicle).is_some() {
                return Err(invalid("повтор идентификатора автомобиля"));
            }
        }
        let mut parts = BTreeMap::new();
        for part in definition.parts {
            if !label(&part.name) || part.vehicles.is_empty() || part.vehicles.len() > MAX_VEHICLES
            {
                return Err(invalid(format!(
                    "название или доступность детали {}",
                    part.id
                )));
            }
            let mut available = BTreeSet::new();
            for id in &part.vehicles {
                if !available.insert(id) {
                    return Err(invalid(format!("повтор автомобиля у детали {}", part.id)));
                }
                let vehicle = vehicles
                    .get(id)
                    .ok_or_else(|| invalid(format!("нет автомобиля {id} у детали {}", part.id)))?;
                if !vehicle
                    .mounts
                    .iter()
                    .any(|mount| mount.slot == part.slot && mount.fit == part.fit)
                {
                    return Err(invalid(format!(
                        "несовместимое крепление {} на {id}",
                        part.id
                    )));
                }
            }
            if parts.insert(part.id.clone(), part).is_some() {
                return Err(invalid("повтор идентификатора детали"));
            }
        }
        Ok(Self { vehicles, parts })
    }

    /// Look up a vehicle by stable identity.
    pub fn vehicle(&self, id: &VehicleId) -> Option<&VehicleDefinition> {
        self.vehicles.get(id)
    }

    /// Look up a tuning part by stable identity.
    pub fn part(&self, id: &PartId) -> Option<&PartDefinition> {
        self.parts.get(id)
    }

    /// All vehicle definitions, ordered by stable ID rather than file position.
    pub fn vehicles(&self) -> impl Iterator<Item = &VehicleDefinition> {
        self.vehicles.values()
    }

    /// All tuning definitions, ordered by stable ID.
    pub fn parts(&self) -> impl Iterator<Item = &PartDefinition> {
        self.parts.values()
    }

    /// Declared compatible parts for a vehicle; an unknown vehicle yields none.
    pub fn parts_for<'a>(&'a self, id: &'a VehicleId) -> impl Iterator<Item = &'a PartDefinition> {
        self.parts
            .values()
            .filter(move |part| part.vehicles.contains(id))
    }
}

pub(crate) fn parse<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, CatalogError> {
    if text.len() > MAX_CATALOG_BYTES {
        return Err(invalid("файл описания превышает допустимый размер"));
    }
    ron::from_str(text).map_err(|error| CatalogError::Format(error.to_string()))
}
