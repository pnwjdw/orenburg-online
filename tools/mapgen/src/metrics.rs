//! Source metrics for the projected city extract, before the final island boundary.

use crate::{cutout::inside_segment, extract::CityExtract, tags::building_height, ways::WayUse};
use std::collections::BTreeMap;

/// Counts and metric lengths from the exact OSM objects retained by extraction.
#[derive(Debug, Default, PartialEq)]
pub struct MapMetrics {
    /// Buildings counted once per OSM feature. Building parts are distinguished.
    pub buildings: usize,
    /// Retained buildings whose complete height is estimated.
    pub estimated_heights: usize,
    /// Road centerlines by the original highway tag, measured inside the extract.
    pub road_lengths_m: BTreeMap<String, f64>,
    /// Source-tagged node placements.
    pub mapped_points: usize,
    /// Input features needing attention before geometry generation.
    pub incomplete_features: usize,
}

/// Measure the city extract without using widened road surfaces or generated roofs.
pub fn measure(city: &CityExtract) -> MapMetrics {
    let mut metrics = MapMetrics {
        mapped_points: city.points.len(),
        incomplete_features: city.incomplete.len(),
        ..MapMetrics::default()
    };
    for feature in city.ways.values() {
        let tags: Vec<_> = feature
            .tags
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        if feature.geometry.uses.contains(&WayUse::Building) {
            metrics.buildings += 1;
            metrics.estimated_heights += usize::from(!building_height(&tags).tagged);
        }
        if feature.geometry.uses.contains(&WayUse::Road)
            && let Some((_, class)) = tags.iter().find(|(name, _)| *name == "highway")
        {
            let road = feature
                .geometry
                .positions
                .windows(2)
                .filter_map(|edge| {
                    let piece = inside_segment(edge[0], edge[1])?;
                    let length = (edge[1].x_m - edge[0].x_m).hypot(edge[1].z_m - edge[0].z_m);
                    Some(length * (piece.end - piece.start))
                })
                .sum::<f64>();
            *metrics
                .road_lengths_m
                .entry((*class).to_owned())
                .or_default() += road;
        }
    }
    for feature in city.areas.values() {
        if feature.uses.contains(&WayUse::Building) {
            let tags: Vec<_> = feature
                .tags
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect();
            metrics.buildings += 1;
            metrics.estimated_heights += usize::from(!building_height(&tags).tagged);
        }
    }
    metrics
}
