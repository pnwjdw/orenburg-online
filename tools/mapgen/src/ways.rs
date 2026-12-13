//! Resolve original OSM way geometry and select the features that touch Orenburg.

use crate::{
    cutout::{polygon_touches_area, way_touches_area},
    node_index::{NodeError, NodeIndex},
    projection::{HorizontalPoint, OrenburgProjection},
    tags::Tags,
};

/// Geometry uses of a source way. Multiple uses can share the same geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WayUse {
    /// Outline of a building.
    Building,
    /// Partial building outline with potentially independent height.
    BuildingPart,
    /// Road or a separate mapped path.
    Road,
    /// Explicitly mapped area of a motor-racing track.
    RacewayArea,
    /// Railway centerline.
    Rail,
    /// River or other linear drainage.
    Waterway,
    /// Water surface polygon.
    WaterArea,
    /// Contiguous vegetation.
    GreenArea,
    /// Park, public garden, station grounds or comparable land use.
    LandArea,
    /// Wall, fence or other linear barrier.
    Barrier,
}

impl WayUse {
    pub(crate) fn requires_closed_way(self) -> bool {
        matches!(
            self,
            Self::Building
                | Self::BuildingPart
                | Self::RacewayArea
                | Self::WaterArea
                | Self::GreenArea
                | Self::LandArea
        )
    }
}

/// A retained way with its original identity and vertex sequence.
#[derive(Debug, PartialEq)]
pub struct ResolvedWay {
    /// Source way ID.
    pub id: i64,
    /// Resolved uses of this geometry.
    pub uses: Vec<WayUse>,
    /// Original OSM node IDs in the same order as the projected positions.
    pub source_nodes: Vec<i64>,
    /// Ordered local coordinates including vertices outside the extraction circle.
    pub positions: Vec<HorizontalPoint>,
}

/// Select tagged ways using exact nodes. A missing node is reported to the caller.
pub fn crop_way(
    id: i64,
    refs: &[i64],
    tags: Tags<'_>,
    nodes: &NodeIndex,
    projection: &OrenburgProjection,
) -> Result<Option<ResolvedWay>, NodeError> {
    let closed = refs.len() >= 4 && refs.first() == refs.last();
    let mut uses = classify(tags);
    if !closed {
        uses.retain(|kind| !kind.requires_closed_way());
    }
    if uses.is_empty() || refs.len() < 2 {
        return Ok(None);
    }
    let positions = nodes.project_way(projection, refs)?;
    let reaches_city = if closed && uses.iter().any(|kind| kind.requires_closed_way()) {
        polygon_touches_area(&positions[..positions.len() - 1], &[])
    } else {
        way_touches_area(&positions)
    };
    Ok(reaches_city.then_some(ResolvedWay {
        id,
        uses,
        source_nodes: refs.to_vec(),
        positions,
    }))
}

pub(crate) fn classify(tags: Tags<'_>) -> Vec<WayUse> {
    let mut uses = Vec::new();
    let value = |key| {
        tags.iter()
            .find_map(|&(name, value)| (name == key).then_some(value))
    };
    let present = |key| value(key).is_some_and(|tag| !tag.is_empty() && tag != "no");
    if value("building").is_some_and(|tag| {
        !matches!(
            tag,
            "" | "no" | "demolished" | "razed" | "proposed" | "construction"
        )
    }) {
        uses.push(WayUse::Building);
    }
    if present("building:part") {
        uses.push(WayUse::BuildingPart);
    }
    let highway = value("highway");
    if highway == Some("raceway") && value("area") == Some("yes") {
        uses.push(WayUse::RacewayArea);
    } else if highway.is_some_and(|tag| {
        !matches!(
            tag,
            "" | "no" | "construction" | "proposed" | "abandoned" | "razed"
        )
    }) {
        uses.push(WayUse::Road);
    }
    if value("railway").is_some_and(|tag| {
        matches!(
            tag,
            "rail" | "light_rail" | "subway" | "tram" | "narrow_gauge" | "disused"
        )
    }) {
        uses.push(WayUse::Rail);
    }
    let waterway = value("waterway");
    if waterway.is_some_and(|tag| matches!(tag, "river" | "stream" | "canal" | "drain" | "ditch")) {
        uses.push(WayUse::Waterway);
    }
    let natural = value("natural");
    let landuse = value("landuse");
    if natural == Some("water")
        || waterway == Some("riverbank")
        || landuse.is_some_and(|tag| matches!(tag, "reservoir" | "basin"))
    {
        uses.push(WayUse::WaterArea);
    }
    if natural.is_some_and(|tag| matches!(tag, "wood" | "scrub" | "grassland"))
        || landuse.is_some_and(|tag| matches!(tag, "forest" | "grass" | "meadow" | "orchard"))
    {
        uses.push(WayUse::GreenArea);
    }
    if value("leisure")
        .is_some_and(|tag| matches!(tag, "park" | "garden" | "recreation_ground" | "playground"))
        || natural == Some("beach")
        || landuse.is_some_and(|tag| matches!(tag, "industrial" | "cemetery" | "railway"))
        || value("railway") == Some("station")
        || value("amenity") == Some("place_of_worship")
        || value("shop") == Some("mall")
        || present("historic")
        || present("tourism")
    {
        uses.push(WayUse::LandArea);
    }
    if value("barrier")
        .is_some_and(|tag| matches!(tag, "fence" | "wall" | "hedge" | "retaining_wall"))
    {
        uses.push(WayUse::Barrier);
    }
    uses
}
