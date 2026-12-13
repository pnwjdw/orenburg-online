//! Finish the verified unprotected service-road end at the northeast shoreline.

use super::{ALL_LEVELS, Generator, LinearProfile, Section, lerp, point_mm, vertex};
use crate::{
    extract::CityExtract, material::MapMaterial, meshes::Triangles, projection::HorizontalPoint,
    tile_mesh::WorldVertex, ways::WayUse,
};
use std::io;

mod approach;
pub(super) use approach::{Approach, TILE as APPROACH_TILE};

const WAY: i64 = 831_796_360;
const SOURCE_TIMESTAMP: i64 = 1_795_555_283;
const SOURCE_REFS: [i64; 5] = [
    7_765_682_967,
    7_765_682_966,
    7_765_682_965,
    7_765_682_962,
    7_765_682_963,
];
const SOURCE_XZ_MM: [[i32; 2]; 5] = [
    [5_674_094, -8_382_786],
    [5_705_763, -8_368_035],
    [5_740_366, -8_349_605],
    [5_766_519, -8_331_743],
    [5_834_963, -8_286_738],
];
const CLIPPED_END_XZ_MM: [i32; 2] = [5_816_000, -8_299_207];
const ROAD_WIDTH_M: f64 = 3.0;
const GUARD_HALF_WIDTH_M: f64 = 1.42;
const GUARD_HEIGHT_M: f64 = 0.80;

pub(super) fn matches_source(city: &CityExtract) -> bool {
    let Some(way) = city.ways.get(&WAY) else {
        return false;
    };
    city.header.timestamp == Some(SOURCE_TIMESTAMP)
        && matches!(way.tags.as_slice(), [(key, value)] if key == "highway" && value == "service")
        && way.geometry.uses == [WayUse::Road]
        && way.geometry.source_nodes == SOURCE_REFS
        && way.geometry.positions.len() == SOURCE_XZ_MM.len()
        && way
            .geometry
            .positions
            .iter()
            .zip(SOURCE_XZ_MM)
            .all(|(&pos, xy)| at(pos, xy))
        && !city
            .ways
            .iter()
            .any(|(&id, other)| id != WAY && other.geometry.source_nodes.contains(&SOURCE_REFS[4]))
}

fn at(point: HorizontalPoint, mm: [i32; 2]) -> bool {
    point_mm(point).is_ok_and(|point| [point.x, point.z] == mm)
}

impl Generator<'_> {
    pub(super) fn finish_coastal_end(
        &mut self,
        id: i64,
        run: &[HorizontalPoint],
        profile: &LinearProfile,
        width_m: f64,
    ) -> io::Result<()> {
        if !self.verified_coastal_end || id != WAY || width_m != ROAD_WIDTH_M {
            return Ok(());
        }
        let (Some(&start), Some(&end)) = (run.first(), run.last()) else {
            return Ok(());
        };
        if !at(start, SOURCE_XZ_MM[0])
            || !at(end, CLIPPED_END_XZ_MM)
            || !self
                .shore
                .signed_distance(end)
                .is_some_and(|distance| distance.abs() <= 0.005)
        {
            return Ok(());
        }
        let (Some(front), Some(back)) = (
            distance_before_end(profile, 10.24),
            distance_before_end(profile, 9.76),
        ) else {
            return Ok(());
        };

        let inset = (0.50 * ROAD_WIDTH_M - GUARD_HALF_WIDTH_M) / ROAD_WIDTH_M;
        let left = |station: Section| lerp(station.left, station.right, inset);
        let right = |station: Section| lerp(station.left, station.right, 1.0 - inset);
        let footprint = [left(front), right(front), right(back), left(back)];
        if !footprint
            .iter()
            .all(|&point| self.shore.signed_distance(point).is_some_and(|d| d > 0.0))
        {
            return Ok(());
        }
        let heights = [front.base, front.base, back.base, back.base];
        let mut floor = [[0; 3]; 4];
        let mut roof = [[0; 3]; 4];
        for index in 0..4 {
            // Seat the lower edge in the existing road across the sampled grade.
            floor[index] = vertex(footprint[index], heights[index] - 0.015)?;
            roof[index] = vertex(footprint[index], heights[index] + GUARD_HEIGHT_M)?;
        }
        self.add(solid(floor, roof), MapMaterial::Rail, ALL_LEVELS, true)?;
        if self.elevation.is_some() {
            self.coastal_approach = Approach::new(run, profile, |point| {
                self.shore
                    .signed_distance(point)
                    .is_some_and(|distance| distance > 0.0)
            });
        }
        Ok(())
    }
}

/// Insert an end treatment by distance along the actual retained vehicle surface.
fn distance_before_end(profile: &LinearProfile, distance: f64) -> Option<Section> {
    let target = profile.0.last()?.distance - distance;
    let &[before, after] = profile.0.array_windows().rev().find(|pair| {
        pair[0].distance <= target
            && target <= pair[1].distance
            && pair[1].distance > pair[0].distance
    })?;
    let fraction = (target - before.distance) / (after.distance - before.distance);
    let base = (after.base - before.base).mul_add(fraction, before.base);
    Some(Section {
        left: lerp(before.left, after.left, fraction),
        right: lerp(before.right, after.right, fraction),
        base,
        distance: target,
    })
}

/// The same finite closed volume is submitted to all render LODs and physics.
fn solid(floor: [WorldVertex; 4], roof: [WorldVertex; 4]) -> Triangles {
    let mut mesh = Vec::with_capacity(12);
    mesh.extend([
        [roof[0], roof[1], roof[2]],
        [roof[0], roof[2], roof[3]],
        [floor[0], floor[2], floor[1]],
        [floor[0], floor[3], floor[2]],
    ]);
    for a in 0..4 {
        let b = (a + 1) % 4;
        mesh.extend([[floor[a], floor[b], roof[b]], [floor[a], roof[b], roof[a]]]);
    }
    mesh
}
