//! Deterministic street lamps for source roads that lack mapped lamp locations.

use super::{LinearProfile, Section, junction, lerp, value, vertex};
use crate::{
    chunks::{ChunkId, PointMm},
    material::MapMaterial,
    projection::HorizontalPoint,
    tags::{RoadWidth, Tags},
    tile_builder::Tiles,
    tile_data::{Placement, STREET_LAMP_FALLBACK},
    tile_mesh::WorldVertex,
};
use rstar::RTree;
use std::io;

const SPACING_M: f64 = 35.0;
const CLEAR_RADIUS_M: f64 = 30.0;
const OUTER_INSET_M: f64 = 0.35;
const MIN_SIDEWALK_M: f64 = 1.0;
const MIN_END_DISTANCE_M: f64 = 8.0;
const BASE_RADIUS_MM: i32 = 200;
const CURB_TOLERANCE_MM: i32 = 50;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Priority {
    Street,
    ResidentialService,
}

#[derive(Clone, Copy)]
pub(super) struct Candidate {
    priority: Priority,
    way: i64,
    // Right first in OSM way order, then left if the right side is unsafe.
    points: [Option<WorldVertex>; 2],
}

pub(super) fn priority(class: &str, tags: Tags<'_>) -> Option<Priority> {
    if !matches!(value(tags, "lit"), None | Some("yes"))
        || !matches!(value(tags, "layer"), None | Some("0"))
    {
        return None;
    }
    if matches!(
        class,
        "primary" | "secondary" | "tertiary" | "residential" | "unclassified" | "living_street"
    ) && !matches!(value(tags, "access"), Some("no" | "private"))
    {
        return Some(Priority::Street);
    }

    // In this extract a public residential court can be mapped as service
    // plus living_street=yes. A general service drive is not equivalent.
    const ACCESS: &[&str] = &["access", "foot", "vehicle", "motor_vehicle", "motorcar"];
    const CONDITIONAL_ACCESS: &[&str] = &[
        "access:conditional",
        "foot:conditional",
        "vehicle:conditional",
        "motor_vehicle:conditional",
        "motorcar:conditional",
    ];
    (class == "service"
        && value(tags, "living_street") == Some("yes")
        && value(tags, "service").is_none()
        && ACCESS.iter().all(|key| {
            matches!(
                value(tags, key),
                None | Some("yes" | "permissive" | "designated")
            )
        })
        && CONDITIONAL_ACCESS
            .iter()
            .all(|key| value(tags, key).is_none()))
    .then_some(Priority::ResidentialService)
}

pub(super) fn collect(
    output: &mut Vec<Candidate>,
    way: i64,
    profile: &LinearProfile,
    width: RoadWidth,
    priority: Priority,
) -> io::Result<()> {
    let Some(last) = profile.0.last() else {
        return Ok(());
    };
    let [left, right] = width.sidewalks;
    if left < MIN_SIDEWALK_M && right < MIN_SIDEWALK_M {
        return Ok(());
    }
    let mut station = SPACING_M * 0.5;
    let end = last.distance - MIN_END_DISTANCE_M;
    for &[a, b] in profile.0.array_windows() {
        while station <= b.distance && station <= end {
            let fraction = (station - a.distance) / (b.distance - a.distance);
            let base =
                (b.base - a.base).mul_add(fraction, a.base) + f64::from(junction::CURB_MM) * 0.001;
            let point = |sidewalk: f64, on_right: bool| -> io::Result<Option<WorldVertex>> {
                if sidewalk < MIN_SIDEWALK_M {
                    return Ok(None);
                }
                let inset = (sidewalk - OUTER_INSET_M) / width.carriageway;
                let offset = if on_right { 1.0 + inset } else { -inset };
                let across = |section: Section| lerp(section.left, section.right, offset);
                vertex(lerp(across(a), across(b), fraction), base).map(Some)
            };
            output.push(Candidate {
                priority,
                way,
                points: [point(right, true)?, point(left, false)?],
            });
            station += SPACING_M;
        }
    }
    Ok(())
}

pub(super) fn place(
    mut candidates: Vec<Candidate>,
    authored: impl Iterator<Item = HorizontalPoint>,
    tiles: &mut Tiles,
) -> io::Result<()> {
    let mut lamps = RTree::bulk_load(authored.map(|point| [point.x_m, point.z_m]).collect());
    // Keep every previously accepted site: residential service streets can
    // fill remaining gaps but must not preempt ordinary streets.
    candidates.sort_unstable_by_key(|item| (item.priority, item.way, item.points));
    for candidate in candidates {
        for point in candidate.points.into_iter().flatten() {
            let position = [f64::from(point[0]) * 0.001, f64::from(point[2]) * 0.001];
            if lamps
                .locate_within_distance(position, CLEAR_RADIUS_M * CLEAR_RADIUS_M)
                .next()
                .is_some()
            {
                continue;
            }
            if let Some(footing) = supported_footing(tiles, point) {
                tiles.object(Placement {
                    osm_id: 0,
                    kind: STREET_LAMP_FALLBACK,
                    point: footing,
                })?;
                lamps.insert(position);
                break;
            }
        }
    }
    Ok(())
}

fn supported_footing(tiles: &Tiles, point: WorldVertex) -> Option<WorldVertex> {
    let [x, curb_y, z] = point;
    let height = pavement(tiles, x, z, curb_y)?;
    for [dx, dz] in [
        [-BASE_RADIUS_MM, 0],
        [BASE_RADIUS_MM, 0],
        [0, -BASE_RADIUS_MM],
        [0, BASE_RADIUS_MM],
    ] {
        pavement(tiles, x.checked_add(dx)?, z.checked_add(dz)?, height)?;
    }
    Some([x, height, z])
}

fn pavement(tiles: &Tiles, x: i32, z: i32, expected_y: i32) -> Option<i32> {
    let id = ChunkId::containing(PointMm { x, z });
    let [origin_x, origin_z] = id.origin_mm();
    let local = [i64::from(x) - origin_x, i64::from(z) - origin_z];
    let tile = tiles.existing(id)?;
    let mut sidewalk = None::<i32>;
    for facet in &tile.lods[0] {
        let Ok(material) = MapMaterial::try_from(facet.material) else {
            continue;
        };
        if !matches!(
            material,
            MapMaterial::Sidewalk
                | MapMaterial::Road
                | MapMaterial::Water
                | MapMaterial::BuildingRoof
        ) {
            continue;
        }
        let Some(y) = height_at(facet.triangle, local) else {
            continue;
        };
        let delta = y.abs_diff(expected_y);
        match material {
            MapMaterial::Water | MapMaterial::BuildingRoof => return None,
            MapMaterial::Road if delta <= (junction::CURB_MM + CURB_TOLERANCE_MM) as u32 => {
                return None;
            }
            MapMaterial::Sidewalk
                if y > 0
                    && delta <= CURB_TOLERANCE_MM as u32
                    && sidewalk.is_none_or(|height| y > height)
                    && tile.collision.contains(&facet.triangle) =>
            {
                sidewalk = Some(y);
            }
            _ => {}
        }
    }
    sidewalk
}

fn orient(a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> i128 {
    i128::from(b[0] - a[0]) * i128::from(c[1] - a[1])
        - i128::from(b[1] - a[1]) * i128::from(c[0] - a[0])
}

fn height_at(vertices: [WorldVertex; 3], point: [i64; 2]) -> Option<i32> {
    let [a, b, c] = vertices.map(|[x, _, z]| [i64::from(x), i64::from(z)]);
    let area = orient(a, b, c);
    if area == 0 {
        return None;
    }
    let weights = [
        orient(b, c, point),
        orient(c, a, point),
        orient(a, b, point),
    ];
    if weights.iter().any(|&weight| weight * area.signum() < 0) {
        return None;
    }
    let height: i128 = weights
        .into_iter()
        .zip(vertices)
        .map(|(weight, vertex)| weight * i128::from(vertex[1]))
        .sum();
    Some((height as f64 / area as f64).round() as i32)
}
