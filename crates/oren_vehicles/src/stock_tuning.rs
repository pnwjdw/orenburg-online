//! Server-side tuning availability tied to the installed stock geometry.

use crate::{
    CATALOG_VERSION, CatalogDefinition, CatalogError, InstalledPart, LOADOUT_VERSION, Loadout,
    LoadoutDefinition, Mount, PartDefinition, PartId, StockChassisCatalog, VehicleCatalog,
    VehicleDefinition, VehicleId, invalid, parse,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

/// File format produced from the verified vehicle asset catalog.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StockTuningDefinition {
    /// Format version. Version one stores exact stock identities and mounts.
    pub version: u16,
    /// Authored parts and mounting interfaces for each vehicle.
    pub vehicles: Vec<VehicleFit>,
}

/// Tuning compatible with one installed revision of an original chassis.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleFit {
    /// Installed stock model ID.
    pub vehicle: VehicleId,
    /// Exact stock model digest for these fits.
    pub stock_sha256: String,
    /// The stock vehicle's verified attachment points.
    pub mounts: Vec<Mount>,
    /// The actual published parts admitted by those interfaces.
    pub parts: Vec<PartDefinition>,
}

/// Accepted stock fits. Each family uses the same loadout rules as the gallery.
#[derive(Debug, Clone)]
pub struct StockTuning(Arc<BTreeMap<VehicleId, (String, VehicleCatalog)>>);

impl StockTuning {
    /// Read bounded authored RON and verify every fit against the installed chassis.
    pub fn from_ron(text: &str, stock: &StockChassisCatalog) -> Result<Self, CatalogError> {
        Self::new(parse(text)?, stock)
    }

    /// Reject stale stock identities, mismatched mounts, and duplicate families.
    pub fn new(
        definition: StockTuningDefinition,
        stock: &StockChassisCatalog,
    ) -> Result<Self, CatalogError> {
        if definition.version != 1 {
            return Err(CatalogError::Version(definition.version));
        }
        if definition.vehicles.len() > stock.vehicles().len() {
            return Err(invalid("слишком много машин с тюнингом"));
        }
        let mut families = BTreeMap::new();
        for fit in definition.vehicles {
            let id = fit.vehicle;
            let model = stock
                .vehicle(&id)
                .ok_or_else(|| invalid(format!("нет штатной модели {id}")))?;
            if model.model_sha256 != fit.stock_sha256 || families.contains_key(&id) {
                return Err(invalid(format!(
                    "тюнинг не совпадает со штатной моделью {id}"
                )));
            }
            let parts = VehicleCatalog::new(CatalogDefinition {
                version: CATALOG_VERSION,
                vehicles: vec![VehicleDefinition {
                    id: id.clone(),
                    name: id.as_str().to_owned(),
                    handling: model.handling.clone(),
                    mounts: fit.mounts,
                }],
                parts: fit.parts,
            })?;
            families.insert(id, (fit.stock_sha256, parts));
        }
        Ok(Self(Arc::new(families)))
    }

    /// Validate an entire requested configuration before replacing any installed part.
    pub fn selection(
        &self,
        vehicle: &VehicleId,
        stock_sha256: &str,
        parts: Vec<PartId>,
    ) -> Result<Loadout, CatalogError> {
        let (_, catalog) = self
            .0
            .get(vehicle)
            .filter(|(expected, _)| expected == stock_sha256)
            .ok_or_else(|| invalid(format!("тюнинг недоступен для кузова {vehicle}")))?;
        if parts.len() > crate::TuningSlot::ALL.len() {
            return Err(invalid("слишком много установленных деталей"));
        }
        let installed = parts
            .into_iter()
            .map(|part| {
                let slot = catalog
                    .part(&part)
                    .ok_or_else(|| {
                        invalid(format!("деталь {part} недоступна для кузова {vehicle}"))
                    })?
                    .slot;
                Ok(InstalledPart { slot, part })
            })
            .collect::<Result<Vec<_>, CatalogError>>()?;
        Loadout::new(
            LoadoutDefinition {
                version: LOADOUT_VERSION,
                vehicle: vehicle.clone(),
                installed,
            },
            catalog,
        )
    }
}
