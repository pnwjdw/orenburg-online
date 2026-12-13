//! Deterministic lookup of all source node locations needed by OSM ways.

use crate::projection::{HorizontalPoint, OrenburgProjection};

/// Geographic position of an OSM node at its original nanodegree precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodePosition {
    /// OSM id.
    pub id: i64,
    /// Latitude as integer nanodegrees.
    pub latitude: i64,
    /// Longitude as integer nanodegrees.
    pub longitude: i64,
}

/// Problems resolved explicitly during extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeError {
    /// A snapshot refers to two positions for the same source identifier.
    Duplicate(i64),
    /// A way refers to a node missing from the regional extract.
    Missing(i64),
    /// Latitude, longitude or the local projection is invalid.
    OutsideProjection(i64),
}

/// Compact, ordered node locations for the second pass over the same extract.
pub struct NodeIndex(Vec<NodePosition>);

impl NodeIndex {
    /// Build an index without sorting already ordered publisher data.
    pub fn new(mut nodes: Vec<NodePosition>) -> Result<Self, NodeError> {
        if !nodes.is_sorted_by_key(|node| node.id) {
            nodes.sort_unstable_by_key(|node| node.id);
        }
        if let Some(duplicate) = nodes.windows(2).find(|pair| pair[0].id == pair[1].id) {
            return Err(NodeError::Duplicate(duplicate[0].id));
        }
        Ok(Self(nodes))
    }

    /// Number of unique source nodes indexed.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no source nodes were read.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Find a position without losing its original integer coordinates.
    pub fn get(&self, id: i64) -> Option<NodePosition> {
        self.0
            .binary_search_by_key(&id, |node| node.id)
            .ok()
            .map(|index| self.0[index])
    }

    /// Project the complete source sequence, including vertices beyond the extraction circle.
    pub fn project_way(
        &self,
        projection: &OrenburgProjection,
        refs: &[i64],
    ) -> Result<Vec<HorizontalPoint>, NodeError> {
        refs.iter()
            .map(|&id| {
                let source = self.get(id).ok_or(NodeError::Missing(id))?;
                projection
                    .project(
                        source.latitude as f64 * 1e-9,
                        source.longitude as f64 * 1e-9,
                    )
                    .ok_or(NodeError::OutsideProjection(id))
            })
            .collect()
    }
}
