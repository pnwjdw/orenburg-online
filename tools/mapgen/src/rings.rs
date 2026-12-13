//! Assemble exact OSM multipolygon member ways by shared source node IDs.

use std::collections::{BTreeMap, BTreeSet};

/// A way with its complete, ordered sequence of OSM node IDs.
#[derive(Clone, Copy)]
pub struct MemberWay<'a> {
    /// Source way identifier.
    pub id: i64,
    /// Original node order.
    pub nodes: &'a [i64],
}

/// Structural defects in one outer or inner member set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingError {
    /// A way is listed more than once or has no usable edge.
    InvalidWay(i64),
    /// An endpoint is dangling or has multiple plausible ring continuations.
    InvalidJunction(i64),
    /// A completed cycle has fewer than three distinct nodes or repeats one.
    InvalidCycle,
}

/// Assemble one role (outer or inner). Return closed rings sorted by their IDs.
pub fn assemble(members: &[MemberWay<'_>]) -> Result<Vec<Vec<i64>>, RingError> {
    let mut remaining = BTreeMap::new();
    let mut endpoints: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut rings = Vec::new();
    let mut seen = BTreeSet::new();
    for member in members {
        let Some((&first, &last)) = member.nodes.first().zip(member.nodes.last()) else {
            return Err(RingError::InvalidWay(member.id));
        };
        if !seen.insert(member.id) || member.nodes.len() < 2 {
            return Err(RingError::InvalidWay(member.id));
        }
        if first == last {
            rings.push(canonical(member.nodes.to_vec())?);
        } else {
            remaining.insert(member.id, member.nodes);
            for node in [first, last] {
                endpoints.entry(node).or_default().push(member.id);
            }
        }
    }
    if let Some((&node, _)) = endpoints.iter().find(|(_, ways)| ways.len() != 2) {
        return Err(RingError::InvalidJunction(node));
    }
    while let Some((_, initial)) = remaining.pop_first() {
        let mut ring = initial.to_vec();
        let start = initial[0];
        let mut join = initial[initial.len() - 1];
        while join != start {
            let neighbors = endpoints
                .get(&join)
                .ok_or(RingError::InvalidJunction(join))?;
            let way = neighbors
                .iter()
                .find_map(|id| remaining.remove(id))
                .ok_or(RingError::InvalidJunction(join))?;
            if way[0] == join {
                ring.extend(way.iter().skip(1).copied());
                join = way[way.len() - 1];
            } else {
                ring.extend(way.iter().rev().skip(1).copied());
                join = way[0];
            }
        }
        rings.push(canonical(ring)?);
    }
    rings.sort_unstable();
    Ok(rings)
}

fn canonical(mut ring: Vec<i64>) -> Result<Vec<i64>, RingError> {
    ring.pop();
    if ring.len() < 3 || ring.iter().copied().collect::<BTreeSet<_>>().len() != ring.len() {
        return Err(RingError::InvalidCycle);
    }
    let (start, _) = ring
        .iter()
        .enumerate()
        .min_by_key(|(_, id)| *id)
        .ok_or(RingError::InvalidCycle)?;
    ring.rotate_left(start);
    if ring[1] > ring[ring.len() - 1] {
        ring[1..].reverse();
    }
    ring.push(ring[0]);
    Ok(ring)
}
