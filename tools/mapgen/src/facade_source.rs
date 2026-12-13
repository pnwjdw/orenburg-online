//! Retain original, uncut building inputs for a later visual facade pass.

use crate::{areas::Polygon, projection::HorizontalPoint, tags::Tags};
use std::collections::BTreeMap;

const MAX_VERTICES_PER_BUILDING: usize = 8_192;
const MAX_TAG_BYTES: usize = 256;
const MAX_ADDRESS_FIELDS: usize = 24;

/// Original OSM namespace and object ID. Equal numbers in the two namespaces are distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OsmBuildingId {
    /// A closed OSM way.
    Way(i64),
    /// An OSM multipolygon relation.
    Relation(i64),
}

/// Identity within one OSM snapshot, independent of tile number or clipping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FacadeKey {
    /// Source object, with its original namespace.
    pub source: OsmBuildingId,
    /// Original polygon ordinal of the resolved object, including skipped polygons.
    pub polygon: u32,
}

/// Exact source tag values. Missing tags remain absent even when geometry used a fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacadeTags {
    /// Value of `building`.
    pub building: Option<Box<str>>,
    /// Value of `building:part`.
    pub building_part: Option<Box<str>>,
    /// Value of `building:levels`, including fractional source values.
    pub levels: Option<Box<str>>,
    /// Value of `building:min_level`.
    pub min_level: Option<Box<str>>,
    /// Value of `building:material`.
    pub material: Option<Box<str>>,
    /// Value of `building:colour`.
    pub colour: Option<Box<str>>,
    /// Value of `height` in the source's own notation.
    pub height: Option<Box<str>>,
    /// Value of `min_height` in the source's own notation.
    pub min_height: Option<Box<str>>,
    /// Value of `roof:shape`.
    pub roof_shape: Option<Box<str>>,
    /// Value of `roof:material`.
    pub roof_material: Option<Box<str>>,
    /// Value of `roof:colour`.
    pub roof_colour: Option<Box<str>>,
    /// Value of `roof:height` in the source's own notation.
    pub roof_height: Option<Box<str>>,
    /// Value of `roof:levels`.
    pub roof_levels: Option<Box<str>>,
    /// Value of `start_date` in the source's own notation.
    pub start_date: Option<Box<str>>,
    /// Exact values of `addr:*`, indexed by the suffix (for example `housenumber`).
    pub address: BTreeMap<Box<str>, Box<str>>,
}

impl FacadeTags {
    /// Numeric source level count when a finite positive decimal was supplied.
    /// Consumers can distinguish unknown levels from a measured row count.
    pub fn level_count(&self) -> Option<f64> {
        let levels = self.levels.as_deref()?.trim().parse::<f64>().ok()?;
        (levels.is_finite() && levels > 0.0).then_some(levels)
    }

    fn from_source(tags: Tags<'_>) -> Option<Self> {
        let exact = |key| {
            tags.iter()
                .find_map(|&(name, value)| (name == key).then_some(value))
                .map(bounded)
                .transpose()
        };
        let mut address = BTreeMap::new();
        for &(key, value) in tags {
            if let Some(suffix) = key.strip_prefix("addr:") {
                if suffix.is_empty() || address.len() >= MAX_ADDRESS_FIELDS {
                    return None;
                }
                if address
                    .insert(bounded(suffix).ok()?, bounded(value).ok()?)
                    .is_some()
                {
                    return None;
                }
            }
        }
        Some(Self {
            building: exact("building").ok()?,
            building_part: exact("building:part").ok()?,
            levels: exact("building:levels").ok()?,
            min_level: exact("building:min_level").ok()?,
            material: exact("building:material").ok()?,
            colour: exact("building:colour").ok()?,
            height: exact("height").ok()?,
            min_height: exact("min_height").ok()?,
            roof_shape: exact("roof:shape").ok()?,
            roof_material: exact("roof:material").ok()?,
            roof_colour: exact("roof:colour").ok()?,
            roof_height: exact("roof:height").ok()?,
            roof_levels: exact("roof:levels").ok()?,
            start_date: exact("start_date").ok()?,
            address,
        })
    }
}

fn bounded(value: &str) -> Result<Box<str>, ()> {
    (value.len() <= MAX_TAG_BYTES)
        .then(|| value.into())
        .ok_or(())
}

/// One facade's original footprint and existing generated vertical coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FacadeSource {
    /// Original object and its resolved polygon ordinal.
    pub key: FacadeKey,
    /// Full source footprint with exact projected vertices, including courtyard rings.
    pub footprint: Polygon,
    /// Foundation height selected by the generator before embedding the walls.
    pub foundation_y_m: f64,
    /// Y at the bottom and top of the emitted wall triangles, in world millimetres.
    pub wall_y_mm: [i32; 2],
    /// Y of the emitted roof triangles, in world millimetres.
    pub roof_y_mm: i32,
    /// Bounded, known source tags only.
    pub tags: FacadeTags,
}

impl FacadeSource {
    /// Look up a full projected edge in source order. Ring 0 is the outside, then courtyard rings.
    pub fn edge(&self, ring: u32, edge: u32) -> Option<[HorizontalPoint; 2]> {
        let positions = if ring == 0 {
            &self.footprint.outer
        } else {
            self.footprint.holes.get((ring - 1) as usize)?
        };
        let pair = positions.get(edge as usize..)?.get(..2)?;
        Some([pair[0], pair[1]])
    }
}

/// In-memory opt-in result. Map storage still uses the ordinary tile build only.
#[derive(Default, Debug, PartialEq)]
pub struct FacadeSources {
    /// Complete original facade polygons in the generator's way/relation and polygon order.
    pub buildings: Vec<FacadeSource>,
    /// Generated polygons whose source exceeded facade metadata bounds.
    pub omitted: usize,
}

impl FacadeSources {
    pub(crate) fn retain(
        &mut self,
        source: OsmBuildingId,
        polygon_index: usize,
        footprint: &Polygon,
        tags: Tags<'_>,
        foundation_y_m: f64,
        wall_roof_y_mm: [i32; 3],
    ) {
        let vertices = footprint
            .holes
            .iter()
            .try_fold(footprint.outer.len(), |total, ring| {
                total.checked_add(ring.len())
            });
        if let (Some(polygon), Some(tags)) = (
            u32::try_from(polygon_index).ok(),
            FacadeTags::from_source(tags),
        ) && vertices.is_some_and(|length| length <= MAX_VERTICES_PER_BUILDING)
        {
            let [wall_bottom, wall_top, roof_y_mm] = wall_roof_y_mm;
            self.buildings.push(FacadeSource {
                key: FacadeKey { source, polygon },
                footprint: footprint.clone(),
                foundation_y_m,
                wall_y_mm: [wall_bottom, wall_top],
                roof_y_mm,
                tags,
            });
        } else {
            self.omitted += 1;
        }
    }
}
