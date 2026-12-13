//! Load immutable linework that belongs to the active city-map snapshot.
use sha2::{Digest, Sha256};
use std::io;

type Edge = [[i32; 2]; 2];
const HEADER: usize = 74;
const EDGE_BYTES: usize = 16;
const MAX_EDGES: usize = 400_000;
const MAX_TILE_SPAN: i64 = 256_000;
const MAP_WORLD_LIMIT_MM: i32 = 32_768_000;

/// Verified north-up segments, in exact millimetres and sorted by X/Z.
pub struct OverviewLines(Vec<Edge>, pub(super) String);

impl OverviewLines {
    /// Exact upper byte limit for the whole prepared index.
    pub const MAX_BYTES: usize = HEADER + EDGE_BYTES * MAX_EDGES;

    /// Open the prepared index and bind both source and active map fingerprints.
    pub fn decode(bytes: &[u8], source: [u8; 32], index: [u8; 32]) -> io::Result<Self> {
        if !(HEADER..=Self::MAX_BYTES).contains(&bytes.len())
            || bytes[0..4] != *b"ORMM"
            || bytes[4..6] != [1, 0]
        {
            return Err(io::Error::other("invalid map overview version"));
        }
        if bytes[6..38] != source || bytes[38..70] != index {
            return Err(io::Error::other(
                "map overview belongs to another indexed map",
            ));
        }
        let count = u32::from_le_bytes([bytes[70], bytes[71], bytes[72], bytes[73]]) as usize;
        if !(1..=MAX_EDGES).contains(&count) || bytes.len() != HEADER + EDGE_BYTES * count {
            return Err(io::Error::other("invalid map overview edge count"));
        }
        let mut edges = Vec::with_capacity(count);
        for item in bytes[HEADER..].as_chunks::<EDGE_BYTES>().0 {
            let mut words = [0; 4];
            for (number, bits) in words.iter_mut().zip(item.as_chunks::<4>().0) {
                *number = i32::from_le_bytes(*bits);
            }
            let [x0, z0, x1, z1] = words;
            let edge = [[x0, z0], [x1, z1]];
            if edge[0] >= edge[1]
                || words
                    .into_iter()
                    .any(|word| !(-MAP_WORLD_LIMIT_MM..=MAP_WORLD_LIMIT_MM).contains(&word))
                || i64::from(x0).abs_diff(i64::from(x1)) > MAX_TILE_SPAN as u64
                || i64::from(z0).abs_diff(i64::from(z1)) > MAX_TILE_SPAN as u64
                || edges.last().is_some_and(|record| record >= &edge)
            {
                return Err(io::Error::other("invalid or duplicate overview primitive"));
            }
            edges.push(edge);
        }
        Ok(Self(edges, format!("{:x}", Sha256::digest(bytes))))
    }

    /// Number of unique source segments.
    pub fn count(&self) -> usize {
        self.0.len()
    }

    pub(super) fn oriented_edge(&self, id: i32) -> Option<Edge> {
        let index = id.unsigned_abs().checked_sub(1)? as usize;
        let mut edge = *self.0.get(index)?;
        if id < 0 {
            edge.reverse();
        }
        Some(edge)
    }

    /// Yield immutable metre segments which may overlap the given world bounds.
    /// The caller clips them to the exact rendering rectangle.
    pub fn candidates(
        &self,
        min: [f64; 2],
        max: [f64; 2],
    ) -> impl Iterator<Item = [[f64; 2]; 2]> + '_ {
        let [min_x, min_z] = min.map(|coordinate| coordinate * 1000.0);
        let [max_x, max_z] = max.map(|coordinate| coordinate * 1000.0);
        let first = self
            .0
            .partition_point(|line| f64::from(line[0][0]) < min_x - MAX_TILE_SPAN as f64);
        let last = self.0[first..].partition_point(|line| f64::from(line[0][0]) <= max_x) + first;
        self.0[first..last]
            .iter()
            .filter(move |edge| {
                f64::from(edge[1][0]) >= min_x
                    && f64::from(edge[0][1].min(edge[1][1])) <= max_z
                    && f64::from(edge[0][1].max(edge[1][1])) >= min_z
            })
            .map(|edge| edge.map(|point| point.map(|coordinate| f64::from(coordinate) * 0.001)))
    }
}
