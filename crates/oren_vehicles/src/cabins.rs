//! Verified front-seat anchors in the local coordinate system of the stock GLB.

use crate::{CatalogError, StockChassis, StockChassisCatalog, VehicleId, invalid, parse};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

/// Points measured in metres, +X right, +Y up, -Z forward.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontSeats {
    /// Driver's hip reference beside the source steering wheel.
    pub driver: [f32; 3],
    /// Directly recorded passenger reference where the source has one.
    pub passenger: Option<[f32; 3]>,
    /// Steering wheel centre from the original geometry.
    #[serde(default, deserialize_with = "recorded_point")]
    pub steering: Option<[f32; 3]>,
}

fn recorded_point<'de, D>(input: D) -> Result<Option<[f32; 3]>, D::Error>
where
    D: Deserializer<'de>,
{
    <[f32; 3]>::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: VehicleId,
    model_sha256: String,
    seats: FrontSeats,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    version: u16,
    cabins: Vec<Entry>,
}

/// Source positions associated with the exact corresponding stock chassis.
#[derive(Debug, Clone, PartialEq)]
pub struct CabinCatalog(BTreeMap<VehicleId, FrontSeats>);

impl CabinCatalog {
    /// Validate the geometry, handedness and file identity of every recorded cabin.
    pub fn from_ron(text: &str, stock: &StockChassisCatalog) -> Result<Self, CatalogError> {
        let data: Data = parse(text)?;
        if data.version != 1 {
            return Err(CatalogError::Version(data.version));
        }
        if data.cabins.len() > stock.vehicles().len() {
            return Err(invalid("больше кабин, чем штатных шасси"));
        }
        let mut cabins = BTreeMap::new();
        for entry in data.cabins {
            let chassis = stock
                .vehicle(&entry.id)
                .ok_or_else(|| invalid(format!("нет штатного кузова {}", entry.id)))?;
            if entry.model_sha256 != chassis.model_sha256
                || !entry.seats.validate(chassis)
                || cabins.insert(entry.id.clone(), entry.seats).is_some()
            {
                return Err(invalid(format!(
                    "кабина не соответствует кузову {}",
                    entry.id
                )));
            }
        }
        Ok(Self(cabins))
    }

    /// Front-seat data measured for the selected asset.
    pub fn front_seats(&self, id: &VehicleId) -> Option<&FrontSeats> {
        self.0.get(id)
    }

    /// Append independently verified source entries without shadowing a cabin.
    pub fn append(&mut self, other: Self) -> Result<(), CatalogError> {
        if let Some(id) = other.0.keys().find(|id| self.0.contains_key(*id)) {
            return Err(invalid(format!("Повтор проверенной кабины {id}")));
        }
        self.0.extend(other.0);
        Ok(())
    }
}

impl FrontSeats {
    fn validate(&self, stock: &StockChassis) -> bool {
        let [low, high] = stock.body_bounds;
        let within_body = |point: [f32; 3]| {
            point
                .into_iter()
                .zip(low.into_iter().zip(high))
                .all(|(coordinate, (low, high))| {
                    coordinate.is_finite() && (low..=high).contains(&coordinate)
                })
        };
        let [driver_x, _, driver_z] = self.driver;
        within_body(self.driver)
            && driver_x <= 0.04
            && self.steering.is_none_or(|steering| {
                let [wheel_x, _, wheel_z] = steering;
                within_body(steering)
                    && wheel_x <= 0.04
                    && (wheel_x - driver_x).abs() < 0.24
                    && wheel_z <= driver_z
            })
            && self
                .passenger
                .is_none_or(|point| within_body(point) && point[0] - driver_x > 0.25)
    }
}
