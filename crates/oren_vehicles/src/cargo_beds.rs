//! Exact-stock profiles for verified open pickup beds.

use crate::{CatalogError, StockChassis, StockChassisCatalog, VehicleId, invalid, parse};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Pickup bed measurements in stock-model metres, +X right, +Y up, +Z aft.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CargoBedGeometry {
    floor_y: f32,
    opening_xz: [[f32; 2]; 2],
    walkable_xz: [[f32; 2]; 2],
    barrier_tops_y: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    open_tailgate: Option<OpenTailgateGeometry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenTailgateGeometry {
    floor_end_z: f32,
    deck: [[f32; 3]; 2],
}

impl CargoBedGeometry {
    /// Upper surface of the verified load floor.
    pub fn floor_y(self) -> f32 {
        self.floor_y
    }

    /// Verified interior floor rectangle as minimum and maximum [X, Z].
    pub fn walkable_xz(self) -> [[f32; 2]; 2] {
        self.walkable_xz
    }

    /// Original interior floor end and conservative lowered deck bounds.
    /// Present only when both configurations were measured on this stock GLB.
    pub fn open_tailgate(self) -> Option<(f32, [[f32; 3]; 2])> {
        self.open_tailgate.map(|gate| (gate.floor_end_z, gate.deck))
    }
    /// Five non-overlapping boxes as [minimum, maximum] in floor, cab, left,
    /// right, closed tail order. This is the closed-tail stock shell.
    pub fn shell_boxes(self, body: [[f32; 3]; 2]) -> Option<[[[f32; 3]; 2]; 5]> {
        let [[lo_x, lo_y, lo_z], [hi_x, hi_y, hi_z]] = body;
        let [[left, front], [right, back]] = self.opening_xz;
        let [[walk_lo_x, walk_lo_z], [walk_hi_x, walk_hi_z]] = self.walkable_xz();
        let [left_top, right_top, tail_top] = self.barrier_tops_y;
        let floor = self.floor_y();

        if !body
            .into_iter()
            .flatten()
            .all(|point| point.is_finite() && point.abs() <= 20.0)
            || !(lo_x < left
                && left <= walk_lo_x
                && walk_lo_x < walk_hi_x
                && walk_hi_x <= right
                && right < hi_x)
            || !(lo_z < front
                && front <= walk_lo_z
                && walk_lo_z < walk_hi_z
                && walk_hi_z <= back
                && back < hi_z)
            || !(lo_y < floor && floor < hi_y)
            || !self
                .barrier_tops_y
                .into_iter()
                .all(|top| floor < top && top <= hi_y)
        {
            return None;
        }

        if let Some((edge, [[deck_left, bottom, start], [deck_right, top, end]])) =
            self.open_tailgate()
            && !(walk_hi_z <= edge
                && edge <= back
                && edge <= start
                && start - edge <= 0.20
                && start < hi_z
                && (0.25..=1.0).contains(&(end - start))
                && lo_y + 0.005 <= bottom
                && bottom + 0.005 <= top
                && top <= floor
                && left <= deck_left
                && deck_left < -0.30
                && deck_right > 0.30
                && deck_right <= right
                && ((lo_x + hi_x) - (deck_left + deck_right)).abs() <= 0.001)
        {
            return None;
        }
        Some([
            [[lo_x, lo_y, lo_z], [hi_x, floor, hi_z]],
            [[lo_x, floor, lo_z], [hi_x, hi_y, front]],
            [[lo_x, floor, front], [left, left_top, back]],
            [[right, floor, front], [hi_x, right_top, back]],
            [[lo_x, floor, back], [hi_x, tail_top, hi_z]],
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: VehicleId,
    model_sha256: String,
    geometry: CargoBedGeometry,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    version: u16,
    beds: Vec<Entry>,
}

/// Authored open-bed profiles. Absence keeps the stock closed-shell behavior.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CargoBedCatalog(BTreeMap<VehicleId, Entry>);

impl CargoBedCatalog {
    /// Validate the version, stock identity and shape of every opt-in profile.
    pub fn from_ron(text: &str, stock: &StockChassisCatalog) -> Result<Self, CatalogError> {
        let definition: Definition = parse(text)?;
        if definition.version != 1 {
            return Err(CatalogError::Version(definition.version));
        }
        if definition.beds.len() > stock.vehicles().len() {
            return Err(invalid("больше открытых кузовов, чем штатных шасси"));
        }

        let mut beds = BTreeMap::new();
        for entry in definition.beds {
            let id = entry.id.clone();
            let chassis = stock
                .vehicle(&id)
                .ok_or_else(|| invalid(format!("нет штатного кузова {id}")))?;
            if entry.model_sha256 != chassis.model_sha256
                || entry.geometry.shell_boxes(chassis.body_bounds).is_none()
                || beds.insert(id.clone(), entry).is_some()
            {
                return Err(invalid(format!(
                    "открытый кузов не соответствует шасси {id}"
                )));
            }
        }
        Ok(Self(beds))
    }

    /// Serialize in stable stock ID order without modifying the stock catalog.
    pub fn to_ron(&self) -> Result<String, CatalogError> {
        ron::ser::to_string(&Definition {
            version: 1,
            beds: self.0.values().cloned().collect(),
        })
        .map_err(|error| CatalogError::Format(error.to_string()))
    }

    /// Return a profile only for the same chassis ID, GLB digest, and valid bounds.
    pub fn geometry_for(&self, stock: &StockChassis) -> Option<CargoBedGeometry> {
        let entry = self.0.get(&stock.id)?;
        (entry.model_sha256 == stock.model_sha256
            && entry.geometry.shell_boxes(stock.body_bounds).is_some())
        .then_some(entry.geometry)
    }
}
