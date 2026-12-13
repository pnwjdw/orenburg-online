//! Generate walls and road surfaces from the exact projected OSM geometry.

use crate::{
    areas::Polygon, chunks::PointMm, projection::HorizontalPoint, road::RoadRibbon,
    tags::BuildingHeight, tile_mesh::WorldVertex, triangulate,
};
use std::io;

/// Triangle list ready to be split into tiles.
pub type Triangles = Vec<[WorldVertex; 3]>;

/// Fill a projected shape at one height, preserving interior rings and upward winding.
pub fn horizontal_fill(polygon: &Polygon, height_m: f64) -> io::Result<Triangles> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let height = elevation(height_m).ok_or_else(|| invalid("Некорректная высота поверхности"))?;
    let fill = triangulate::triangulate(polygon)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))?;
    fill.triangles
        .into_iter()
        .map(|triangle| {
            let vertex = |source: triangulate::SourceVertex| -> io::Result<WorldVertex> {
                let position = source
                    .position(polygon)
                    .and_then(PointMm::from_projection)
                    .ok_or_else(|| invalid("Поверхность вне диапазона координат"))?;
                Ok([position.x, height, position.z])
            };
            let [a, b, c] = triangle;
            let [a, b, c] = [vertex(a)?, vertex(b)?, vertex(c)?];
            let delta = |from, to| i128::from(to) - i128::from(from);
            let ax = delta(a[0], b[0]);
            let az = delta(a[2], b[2]);
            let bx = delta(a[0], c[0]);
            let bz = delta(a[2], c[2]);
            if az * bx <= ax * bz {
                return Err(invalid("Квантование нарушило ориентацию поверхности"));
            }
            Ok([a, b, c])
        })
        .collect()
}

/// Build vertical walls around a building and any courtyards.
/// Heights are measured from the supplied leveled foundation.
pub fn walls(
    polygon: &Polygon,
    dimensions: BuildingHeight,
    foundation_m: f64,
) -> Option<Triangles> {
    let bottom = elevation(foundation_m + dimensions.bottom)?;
    let top = elevation(foundation_m + dimensions.top)?;
    if top <= bottom {
        return None;
    }
    let mut result = Vec::new();
    append_ring(&polygon.outer, bottom, top, false, &mut result)?;
    for hole in &polygon.holes {
        append_ring(hole, bottom, top, true, &mut result)?;
    }
    Some(result)
}

fn append_ring(
    positions: &[HorizontalPoint],
    bottom: i32,
    top: i32,
    inner: bool,
    result: &mut Triangles,
) -> Option<()> {
    if positions.len() < 4 || positions.first() != positions.last() {
        return None;
    }
    let positions = positions
        .iter()
        .copied()
        .map(PointMm::from_projection)
        .collect::<Option<Vec<_>>>()?;
    let area: i128 = positions
        .windows(2)
        .map(|pair| {
            i128::from(pair[0].x) * i128::from(pair[1].z)
                - i128::from(pair[0].z) * i128::from(pair[1].x)
        })
        .sum();
    if area == 0 {
        return None;
    }
    let reverse = (area < 0) != inner;
    for pair in positions.windows(2) {
        let mut a = pair[0];
        let mut b = pair[1];
        if a == b {
            continue;
        }
        if reverse {
            std::mem::swap(&mut a, &mut b);
        }
        let base_a = [a.x, bottom, a.z];
        let base_b = [b.x, bottom, b.z];
        let top_a = [a.x, top, a.z];
        let top_b = [b.x, top, b.z];
        result.extend([[base_a, top_a, top_b], [base_a, top_b, base_b]]);
    }
    Some(())
}

/// Mesh a roadway with the sampled elevation on each of its two edges.
pub fn roadway(
    source: &RoadRibbon,
    mut sample: impl FnMut(HorizontalPoint) -> Option<f64>,
) -> Option<Triangles> {
    let mut last: Option<[WorldVertex; 2]> = None;
    let mut result = Vec::with_capacity(source.stations.len().saturating_sub(1) * 2);
    for station in &source.stations {
        let mut vertex = |point| -> Option<WorldVertex> {
            let flat = PointMm::from_projection(point)?;
            Some([flat.x, elevation(sample(point)?)?, flat.z])
        };
        let current = [vertex(station.left)?, vertex(station.right)?];
        if let Some([left, right]) = last {
            result.extend([[left, right, current[1]], [left, current[1], current[0]]]);
        }
        last = Some(current);
    }
    Some(result)
}

pub(crate) fn elevation(metres: f64) -> Option<i32> {
    let value = (metres * 1000.0).round();
    (f64::from(i32::MIN)..=f64::from(i32::MAX))
        .contains(&value)
        .then_some(value as i32)
}
