//! Build an OSM road ribbon without moving the centerline used for map metrics.

use crate::projection::HorizontalPoint;

/// The two edges of the road at one of its original centerline positions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoadStation {
    /// Coordinate on the left in forward way order.
    pub left: HorizontalPoint,
    /// Coordinate on the right in forward way order.
    pub right: HorizontalPoint,
}

/// A constant-width ribbon ready for terrain sampling.
#[derive(Debug)]
pub struct RoadRibbon {
    /// Road corners in source order, with consecutive duplicate positions omitted.
    pub stations: Vec<RoadStation>,
    /// Sum of lengths of the original, unexpanded centerline.
    pub length_m: f64,
}

/// Join adjacent cross sections at a bounded miter around the original centerline.
pub fn ribbon(positions: &[HorizontalPoint], width_m: f64) -> Option<RoadRibbon> {
    ribbon_with_loop_join(positions, width_m, false)
}

pub(crate) fn raceway_ribbon(positions: &[HorizontalPoint], width_m: f64) -> Option<RoadRibbon> {
    ribbon_with_loop_join(positions, width_m, true)
}

fn ribbon_with_loop_join(
    positions: &[HorizontalPoint],
    width_m: f64,
    close_loop: bool,
) -> Option<RoadRibbon> {
    if !width_m.is_finite()
        || width_m <= 0.0
        || positions
            .iter()
            .any(|pos| !pos.x_m.is_finite() || !pos.z_m.is_finite())
    {
        return None;
    }
    let mut positions = positions.to_vec();
    positions.dedup();
    if positions.len() < 2 {
        return None;
    }
    let mut length_m = 0.0;
    let mut normals = Vec::with_capacity(positions.len() - 1);
    for points in positions.windows(2) {
        let dx = points[1].x_m - points[0].x_m;
        let dz = points[1].z_m - points[0].z_m;
        let length = dx.hypot(dz);
        if !length.is_finite() || length == 0.0 {
            return None;
        }
        length_m += length;
        normals.push((dz / length, -dx / length));
    }
    if !length_m.is_finite() {
        return None;
    }
    let half_width = width_m * 0.5;
    let last = positions.len() - 1;
    let closed = close_loop && positions.len() >= 4 && positions.first() == positions.last();
    let mut stations = Vec::with_capacity(positions.len());
    for (index, point) in positions.into_iter().enumerate() {
        let (before, after) = if closed && (index == 0 || index == last) {
            // Both copies of the starting point must use the same wrapped join.
            (normals[last - 1], normals[0])
        } else {
            let before = normals[index.saturating_sub(1)];
            (before, normals.get(index).copied().unwrap_or(before))
        };
        let x = before.0 + after.0;
        let z = before.1 + after.1;
        let denominator = 1.0 + before.0 * after.0 + before.1 * after.1;
        let (x, z) = if denominator > 1e-8 {
            let limit = (1.0 / denominator).min(2.0 / x.hypot(z));
            (x * limit, z * limit)
        } else {
            // An exact reversal uses the last valid normal at the joint.
            before
        };
        let offset = half_width;
        stations.push(RoadStation {
            left: HorizontalPoint {
                x_m: point.x_m + x * offset,
                z_m: point.z_m + z * offset,
            },
            right: HorizontalPoint {
                x_m: point.x_m - x * offset,
                z_m: point.z_m - z * offset,
            },
        });
    }
    Some(RoadRibbon { stations, length_m })
}
