//! Additional OSM features for labels, independent of geometry classification.

use super::{NodeError, NodeIndex, NodePosition, OrenburgProjection, ResolvedWay, WayUse};
use crate::{
    cutout::{polygon_touches_area, way_touches_area},
    tags::Tags,
};

/// The published city has a 25 km radius. Retain a margin of more than
/// 45 km in every direction for streets and complete municipal boundaries.
pub(super) fn in_buffer(point: NodePosition) -> bool {
    (51_000_000_000..=52_500_000_000).contains(&point.latitude)
        && (54_000_000_000..=56_200_000_000).contains(&point.longitude)
}

pub(super) fn classify(tags: Tags<'_>) -> Vec<WayUse> {
    let tag = |key| tags.iter().find_map(|&(k, v)| (key == k).then_some(v));
    let mut uses = Vec::new();
    if tag("highway").is_some() && (tag("name").is_some() || tag("name:ru").is_some()) {
        uses.push(WayUse::Road);
    }
    if tag("shop").is_some()
        || matches!(
            tag("amenity"),
            Some("bank" | "restaurant" | "cafe" | "fast_food" | "pharmacy" | "fuel" | "hospital")
        )
        || tag("healthcare") == Some("hospital")
        || tag("building") == Some("hospital")
        || tag("boundary") == Some("administrative")
        || matches!(tag("place"), Some("suburb" | "city_district" | "borough"))
    {
        uses.push(WayUse::LandArea);
    }
    uses
}

pub(super) fn crop(
    id: i64,
    refs: &[i64],
    mut uses: Vec<WayUse>,
    nodes: &NodeIndex,
    projection: &OrenburgProjection,
) -> Result<Option<ResolvedWay>, NodeError> {
    let closed = refs.len() >= 4 && refs.first() == refs.last();
    if !closed {
        uses.retain(|kind| !kind.requires_closed_way());
    }
    if uses.is_empty() || refs.len() < 2 {
        return Ok(None);
    }
    let positions = nodes.project_way(projection, refs)?;
    let visible = if closed {
        polygon_touches_area(&positions[..positions.len() - 1], &[])
    } else {
        way_touches_area(&positions)
    };
    Ok(visible.then_some(ResolvedWay {
        id,
        uses,
        source_nodes: refs.to_vec(),
        positions,
    }))
}
