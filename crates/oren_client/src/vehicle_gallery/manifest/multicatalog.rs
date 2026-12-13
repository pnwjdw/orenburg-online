//! Strict transport shape for vehicle assets. A selectable model must pass the
//! same RON and GLB checks whether it was verified at startup or on selection.

use super::{Model, Part, cybertruck_family as cybertruck};
use crate::vehicle_gallery::Result;
use oren_vehicles::VehicleId;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_VEHICLES: usize = 16;
const MAX_BATCH_VEHICLES: usize = 2_048;
const MAX_PARTS_PER_VEHICLE: usize = 64;
const MAX_ALL_PARTS: usize = 256;
const MAX_BATCH_PARTS: usize = 8_192;
pub(super) const MAX_FLEET_INDEX: usize = 6 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    pub version: u16,
    pub source: String,
    pub license: String,
    pub vehicles: Vec<Vehicle>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vehicle {
    pub id: VehicleId,
    pub name: String,
    pub definition: String,
    pub definition_sha256: String,
    pub definition_bytes: usize,
    pub model: Model,
    pub parts: Vec<Part>,
    #[serde(default)]
    pub slot_labels: BTreeMap<String, String>,
    #[serde(default)]
    pub provenance: Option<Provenance>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provenance {
    pub source: String,
    pub license: String,
}

pub(super) fn parse(bytes: &[u8]) -> Result<Index> {
    if bytes.len() > MAX_FLEET_INDEX {
        return Err("Мульти-каталог витрины превышает допустимый размер".into());
    }
    let index: Index = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let known = (index.version == 2
        && index.source == super::ORIGINAL_SOURCE
        && index.license == super::ORIGINAL_LICENSE)
        || (matches!(index.version, 3 | 4)
            && index.source == "orenburg-vehicle-catalog"
            && index.license == "per-vehicle");
    let (max_vehicles, max_parts) = if index.version == 4 {
        (MAX_BATCH_VEHICLES, MAX_BATCH_PARTS)
    } else {
        (MAX_VEHICLES, MAX_ALL_PARTS)
    };
    if !known
        || (index.version != 4 && bytes.len() > super::MAX_INDEX)
        || index.vehicles.is_empty()
        || index.vehicles.len() > max_vehicles
        || index.vehicles.iter().map(|v| v.parts.len()).sum::<usize>() > max_parts
    {
        return Err("Неизвестная версия, происхождение или размер мульти-каталога".into());
    }
    let mut identities = BTreeSet::new();
    let mut definitions = BTreeSet::new();
    let mut models = BTreeSet::new();
    let mut shared_assets = BTreeMap::<&str, (&Model, usize)>::new();
    for vehicle in &index.vehicles {
        let proven = match &vehicle.provenance {
            Some(record) => {
                super::valid_provenance(index.version, &record.source, &record.license)
                    && index.version >= 3
            }
            None => index.version == 2,
        };
        if !proven
            || !identities.insert(vehicle.id.as_str())
            || !definitions.insert(&vehicle.definition)
            || vehicle.name.trim().is_empty()
            || vehicle.name.chars().count() > 96
            || vehicle.name.chars().any(char::is_control)
            || !vehicle.definition.starts_with("vehicles/")
            || !vehicle.definition.ends_with(".ron")
            || vehicle.definition_bytes == 0
            || vehicle.definition_bytes > oren_vehicles::MAX_CATALOG_BYTES
            || !sha256(&vehicle.definition_sha256)
            || vehicle.parts.len() > MAX_PARTS_PER_VEHICLE
            || !super::valid_slot_labels(&vehicle.slot_labels, &vehicle.parts)
        {
            return Err("Повтор ID или неверные метаданные определения автомобиля".into());
        }
        check_model(&vehicle.model, vehicle.id.as_str(), &mut models)?;
        let mut local_parts = BTreeSet::new();
        for part in &vehicle.parts {
            if !local_parts.insert(part.id.as_str()) {
                return Err("Деталь автомобиля повторена в мульти-каталоге".into());
            }
            if is_shared_range_rover_flag(index.version, vehicle, part)
                || is_shared_cybertruck_wheel(index.version, vehicle, part)
            {
                if let Some((model, owners)) = shared_assets.get_mut(part.id.as_str()) {
                    if *model != &part.model {
                        return Err("Не совпадают ресурсы общей исходной детали".into());
                    }
                    *owners += 1;
                    continue;
                }
                check_model(&part.model, "shared", &mut models)?;
                shared_assets.insert(part.id.as_str(), (&part.model, 1));
            } else {
                check_model(&part.model, vehicle.id.as_str(), &mut models)?;
            }
            if !identities.insert(part.id.as_str()) {
                return Err("ID автомобиля или детали повторён в мульти-каталоге".into());
            }
        }
    }
    if shared_assets.values().any(|(_, owners)| *owners != 2) {
        return Err("Общая деталь должна иметь обе проверенные привязки".into());
    }
    Ok(index)
}

fn is_shared_range_rover_flag(version: u16, vehicle: &Vehicle, part: &Part) -> bool {
    let id = part.id.as_str();
    version == 4
        && vehicle
            .provenance
            .as_ref()
            .is_some_and(|record| record.source == super::SUPPLIED_SOURCE)
        && matches!(
            (vehicle.id.as_str(), part.slot.as_str(), part.mount.as_str()),
            ("lrrr460l", "hood", "mount_front_flags") | ("lrrr460larm", "roof", "mount_roof")
        )
        && matches!(
            id.strip_prefix("rf_lrrr460larm_t").map(str::as_bytes),
            Some([b'1'..=b'8'])
        )
        && part.fit == "lrrr460larm_rf"
        && part.replace_nodes.is_empty()
        && part.model.path == format!("vehicles/shared/{id}-{}.glb", part.model.sha256)
}

fn is_shared_cybertruck_wheel(version: u16, vehicle: &Vehicle, part: &Part) -> bool {
    let id = part.id.as_str();
    let slot = oren_vehicles::TuningSlot::Wheels;
    version == 4
        && cybertruck::is_finish(vehicle.id.as_str(), &vehicle.model.sha256)
        && vehicle
            .provenance
            .as_ref()
            .is_some_and(|source| source.source == super::SUPPLIED_SOURCE)
        && part.slot == slot.asset_key()
        && part.mount == cybertruck::WHEEL_MOUNT
        && part.fit == cybertruck::SEASONAL_ID
        && part.replace_nodes == slot.stock_replacements()
        && cybertruck::REVIEWED_WHEELS.contains(&(id, part.model.sha256.as_str()))
        && part.model.path == format!("vehicles/shared/{id}-{}.glb", part.model.sha256)
}
fn sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn check_model<'a>(model: &'a Model, owner: &str, paths: &mut BTreeSet<&'a str>) -> Result {
    if !model.path.starts_with(&format!("vehicles/{owner}/"))
        || !model.path.ends_with(".glb")
        || !sha256(&model.sha256)
        || model.bytes < 20
        || model.bytes > super::MAX_GLB
        || model.triangles == 0
        || model.hardpoints.len() > super::MAX_NODES
        || !paths.insert(&model.path)
    {
        return Err("Ресурс повторён или относится к другому автомобилю".into());
    }
    Ok(())
}
