//! Review measurements tied to the exact original stock GLB.

use crate::{CatalogError, PartId, VehicleId, invalid, parse};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const NODES: [&str; 6] = ["door_fl", "door_fr", "door_rl", "door_rr", "hood", "trunk"];
const REVIEWED: &str = include_str!("panels/reviewed.ron");

/// Closed geometry and signed rotation for one independently reviewed hinge.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockHinge {
    /// Model-space hinge origin in metres.
    pub pivot: [f32; 3],
    /// Unit axis shared by the unrotated hinge basis and model space.
    pub axis: [f32; 3],
    /// Model-space bounding box measured from the closed panel's vertices.
    pub bounds: [[f32; 3]; 2],
    /// Opening target about the stored axis in radians.
    #[serde(rename = "angle_degrees", deserialize_with = "from_degrees")]
    pub angle: f32,
    /// Maximum distance of an original vertex from the hinge axis.
    pub radius: f32,
}

fn from_degrees<'de, D: serde::Deserializer<'de>>(input: D) -> Result<f32, D::Error> {
    f32::deserialize(input).map(f32::to_radians)
}

impl StockHinge {
    fn valid(self) -> bool {
        let [min, max] = self.bounds;
        let mut coordinates = min.into_iter().chain(max).chain(self.pivot);
        let axis_length_squared: f32 = self
            .axis
            .into_iter()
            .map(|component| component * component)
            .sum();
        self.angle.is_finite()
            && (5.0_f32.to_radians()..=90.0_f32.to_radians()).contains(&self.angle.abs())
            && (0.01..=10.0).contains(&self.radius)
            && (axis_length_squared - 1.0).abs() <= 0.0001
            && coordinates.all(|value| (-40.0..=40.0).contains(&value))
            && min.into_iter().zip(max).all(|(low, high)| low < high)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Panel {
    node: String,
    hinge: StockHinge,
    #[serde(default)]
    attachments: Vec<AttachedEnvelope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachedEnvelope {
    part: PartId,
    bounds: [[f32; 3]; 2],
    radius: f32,
}

impl AttachedEnvelope {
    fn valid(&self, hinge: StockHinge) -> bool {
        StockHinge {
            bounds: self.bounds,
            radius: self.radius,
            ..hinge
        }
        .valid()
    }
}

struct ReviewedPanel {
    hinge: StockHinge,
    attachments: Vec<AttachedEnvelope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    id: VehicleId,
    model_sha256: String,
    panels: Vec<Panel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    version: u16,
    vehicles: Vec<Profile>,
}

struct ReviewedVehicle {
    sha256: String,
    hinges: BTreeMap<String, ReviewedPanel>,
}

#[derive(Default)]
struct ReviewedStock(BTreeMap<String, ReviewedVehicle>);

impl ReviewedStock {
    fn from_ron(text: &str) -> Result<Self, CatalogError> {
        let data: Data = parse(text)?;
        if data.version != 1 {
            return Err(CatalogError::Version(data.version));
        }
        let mut models = BTreeMap::new();
        for profile in data.vehicles {
            let id = profile.id.as_str();
            let digest = profile.model_sha256;
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || !(1..=NODES.len()).contains(&profile.panels.len())
            {
                return Err(invalid(format!("неверный SHA или число створок {id}")));
            }
            let mut hinges = BTreeMap::new();
            for panel in profile.panels {
                let mut parts = BTreeSet::new();
                if !NODES.contains(&panel.node.as_str())
                    || !panel.hinge.valid()
                    || panel.attachments.iter().any(|attachment| {
                        !attachment.valid(panel.hinge) || !parts.insert(attachment.part.clone())
                    })
                    || hinges
                        .insert(
                            panel.node,
                            ReviewedPanel {
                                hinge: panel.hinge,
                                attachments: panel.attachments,
                            },
                        )
                        .is_some()
                {
                    return Err(invalid(format!("неверный или повторяющийся шарнир {id}")));
                }
            }
            if models
                .insert(
                    id.to_owned(),
                    ReviewedVehicle {
                        sha256: digest,
                        hinges,
                    },
                )
                .is_some()
            {
                return Err(invalid(format!("повтор кузова для створок {id}")));
            }
        }
        Ok(Self(models))
    }
}

fn reviewed_panel(model: &str, digest: &str, node: &str) -> Option<&'static ReviewedPanel> {
    static CATALOG: OnceLock<ReviewedStock> = OnceLock::new();
    let model = CATALOG
        .get_or_init(|| ReviewedStock::from_ron(REVIEWED).unwrap_or_default())
        .0
        .get(model)?;
    if model.sha256 != digest {
        return None;
    }
    model.hinges.get(node)
}

/// Return the measured profile only for an exact reviewed model and node.
pub fn reviewed_stock_hinge(model: &str, digest: &str, node: &str) -> Option<StockHinge> {
    Some(reviewed_panel(model, digest, node)?.hinge)
}

/// Extend only the collision sweep for confirmed parts installed on this panel.
pub fn reviewed_panel_clearance(
    model: &str,
    digest: &str,
    node: &str,
    installed_parts: &[String],
) -> Option<StockHinge> {
    let panel = reviewed_panel(model, digest, node)?;
    let mut sweep = panel.hinge;
    for attachment in panel.attachments.iter().filter(|attachment| {
        installed_parts
            .iter()
            .any(|part| part == attachment.part.as_str())
    }) {
        for axis in 0..3 {
            sweep.bounds[0][axis] = sweep.bounds[0][axis].min(attachment.bounds[0][axis]);
            sweep.bounds[1][axis] = sweep.bounds[1][axis].max(attachment.bounds[1][axis]);
        }
        sweep.radius = sweep.radius.max(attachment.radius);
    }
    Some(sweep)
}
