use crate::{
    CatalogError, FitId, LOADOUT_VERSION, MountId, PartId, VehicleCatalog, VehicleId, invalid,
    parse,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Exclusive tuning categories. Paired skirts and a full wheel set each occupy one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TuningSlot {
    /// One complete front bumper.
    FrontBumper,
    /// One complete rear bumper.
    RearBumper,
    /// One matched left/right skirt set.
    SideSkirts,
    /// One rear spoiler assembly.
    Spoiler,
    /// One complete wheel set, not a separately installed wheel at each corner.
    Wheels,
    /// One hood trim or insert assembly.
    Hood,
    /// One roof attachment assembly.
    Roof,
    /// One complete exhaust assembly.
    Exhaust,
}

impl TuningSlot {
    /// Named mesh for an original removable pair of side skirts.
    pub const STOCK_SIDE_SKIRTS: &'static str = "side_skirts";

    /// All supported categories in stable declaration order.
    pub const ALL: [Self; 8] = [
        Self::FrontBumper,
        Self::RearBumper,
        Self::SideSkirts,
        Self::Spoiler,
        Self::Wheels,
        Self::Hood,
        Self::Roof,
        Self::Exhaust,
    ];

    /// Stable name used by the source preparation and live gallery manifests.
    pub const fn asset_key(self) -> &'static str {
        match self {
            Self::FrontBumper => "front_bumper",
            Self::RearBumper => "rear_bumper",
            Self::SideSkirts => "side_skirts",
            Self::Spoiler => "spoiler",
            Self::Wheels => "wheels",
            Self::Hood => "hood",
            Self::Roof => "roof",
            Self::Exhaust => "exhaust",
        }
    }

    /// Original visible nodes replaced by a fitted assembly in this slot.
    pub const fn stock_replacements(self) -> &'static [&'static str] {
        match self {
            Self::FrontBumper => &["front_bumper"],
            Self::RearBumper => &["rear_bumper"],
            Self::Wheels => &["wheel_fl", "wheel_fr", "wheel_rl", "wheel_rr"],
            Self::Exhaust => &["exhaust_pipe"],
            Self::SideSkirts | Self::Spoiler | Self::Hood | Self::Roof => &[],
        }
    }

    /// Replacement contract for a stock model that exposes its skirts separately.
    pub const fn stock_replacements_for(self, has_side_skirts: bool) -> &'static [&'static str] {
        match (self, has_side_skirts) {
            (Self::SideSkirts, true) => &[Self::STOCK_SIDE_SKIRTS],
            _ => self.stock_replacements(),
        }
    }
}

/// A named declared mating interface; a later model validator resolves its actual hardpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// Stable hardpoint name, unique within the vehicle.
    pub id: MountId,
    /// Exclusive category served by the mount.
    pub slot: TuningSlot,
    /// Required interface profile; equality is necessary but not a geometric fit proof.
    pub fit: FitId,
}

/// An original tuning assembly with explicit vehicle availability and mounting contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartDefinition {
    /// Stable identity of this part variant.
    pub id: PartId,
    /// Human-readable name, independent of identity.
    pub name: String,
    /// Slot occupied by the whole assembly.
    pub slot: TuningSlot,
    /// Required mating interface profile.
    pub fit: FitId,
    /// Explicit vehicle allow-list; a shared fit alone does not grant availability.
    pub vehicles: Vec<VehicleId>,
}

/// A serialized slot assignment; duplicates are rejected when constructing a loadout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPart {
    /// Saved category, checked against the referenced part.
    pub slot: TuningSlot,
    /// Stable part identity.
    pub part: PartId,
}

/// Versioned editable/save data, validated against the catalog on every load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadoutDefinition {
    /// Must equal [`LOADOUT_VERSION`].
    pub version: u16,
    /// Vehicle whose mounting interfaces and availability are used.
    pub vehicle: VehicleId,
    /// At most one installed assembly per slot; omitted slots use the base vehicle.
    pub installed: Vec<InstalledPart>,
}

/// Accepted installed-parts state. Failed validation leaves an existing instance untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loadout {
    vehicle: VehicleId,
    installed: BTreeMap<TuningSlot, PartId>,
}

impl Loadout {
    /// Parse bounded RON and validate the saved selection against current definitions.
    pub fn from_ron(text: &str, catalog: &VehicleCatalog) -> Result<Self, CatalogError> {
        Self::new(parse(text)?, catalog)
    }

    /// Reject unknown vehicles/parts, duplicates, wrong slots and unavailable interfaces.
    pub fn new(
        definition: LoadoutDefinition,
        catalog: &VehicleCatalog,
    ) -> Result<Self, CatalogError> {
        if definition.version != LOADOUT_VERSION {
            return Err(CatalogError::Version(definition.version));
        }
        let vehicle = catalog
            .vehicle(&definition.vehicle)
            .or_else(|| {
                let replacement = definition.vehicle.replacement_for_legacy_id()?;
                catalog.vehicle(&replacement)
            })
            .ok_or_else(|| invalid(format!("нет автомобиля {}", definition.vehicle)))?;
        if definition.installed.len() > TuningSlot::ALL.len() {
            return Err(invalid("слишком много установленных деталей"));
        }
        let mut installed = BTreeMap::new();
        for assignment in definition.installed {
            let part = catalog
                .part(&assignment.part)
                .ok_or_else(|| invalid(format!("нет детали {}", assignment.part)))?;
            if part.slot != assignment.slot
                || !part.vehicles.contains(&vehicle.id)
                || !vehicle
                    .mounts
                    .iter()
                    .any(|mount| mount.slot == part.slot && mount.fit == part.fit)
            {
                return Err(invalid(format!(
                    "деталь {} недоступна в выбранном креплении {}",
                    part.id, vehicle.id
                )));
            }
            if installed.insert(assignment.slot, assignment.part).is_some() {
                return Err(invalid("несколько деталей в одном слоте"));
            }
        }
        Ok(Self {
            vehicle: vehicle.id.clone(),
            installed,
        })
    }

    /// Vehicle identity does not change when replacing individual parts.
    pub fn vehicle(&self) -> &VehicleId {
        &self.vehicle
    }

    /// Current assembly in a slot, or none for the base vehicle.
    pub fn installed(&self, slot: TuningSlot) -> Option<&PartId> {
        self.installed.get(&slot)
    }

    /// Revalidate the whole candidate and then replace its one slot atomically.
    /// This also rejects a selection made stale by a changed catalog.
    pub fn install(
        &mut self,
        part: &PartId,
        catalog: &VehicleCatalog,
    ) -> Result<Option<PartId>, CatalogError> {
        let slot = catalog
            .part(part)
            .ok_or_else(|| invalid(format!("нет детали {part}")))?
            .slot;
        let mut candidate = self.clone();
        let replaced = candidate.installed.insert(slot, part.clone());
        let accepted = Self::new(candidate.definition(), catalog)?;
        *self = accepted;
        Ok(replaced)
    }

    /// Restore the base vehicle assembly at this slot, returning the removed part.
    pub fn remove(&mut self, slot: TuningSlot) -> Option<PartId> {
        self.installed.remove(&slot)
    }

    /// Versioned save data in deterministic slot order, suitable for RON serialization.
    pub fn definition(&self) -> LoadoutDefinition {
        LoadoutDefinition {
            version: LOADOUT_VERSION,
            vehicle: self.vehicle.clone(),
            installed: self
                .installed
                .iter()
                .map(|(&slot, part)| InstalledPart {
                    slot,
                    part: part.clone(),
                })
                .collect(),
        }
    }
}
