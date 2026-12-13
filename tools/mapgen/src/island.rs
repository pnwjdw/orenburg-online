//! Construct the game island from retained OSM footprints and adjoining places.

use crate::{areas::Polygon, extract::CityExtract, footprint::dominant_region, ways::WayUse};
use std::io;

mod contour;
mod raster;

use raster::{Bounds, Grid, Shape};

const BUILDING_RADIUS_M: f64 = 20_000.0;
const BUILDING_BUFFER_M: i32 = 150;
const COAST_BUFFER_M: i32 = 200;
const COAST_PAD: i32 = COAST_BUFFER_M / raster::STEP_M + 3;

/// Keep complete footprints touching the 20 km seed circle, then form one island.
pub fn island_from_extract(city: &CityExtract) -> io::Result<Polygon> {
    let mut buildings = Vec::new();
    let mut places = Vec::new();
    for way in city.ways.values() {
        let points = &way.geometry.positions;
        let closed = points.len() >= 4 && points.first() == points.last();
        let uses = &way.geometry.uses;
        let area = closed
            && (uses.iter().any(|kind| kind.requires_closed_way())
                || tag(&way.tags, "area") == Some("yes"));
        let shape = if area {
            Shape::Area(points, &[])
        } else {
            Shape::Path(points)
        };
        if uses.contains(&WayUse::Building) && closed {
            buildings.push(shape);
        }
        add_place(&mut places, shape, uses, &way.tags);
    }
    for area in city.areas.values() {
        for polygon in &area.polygons {
            let shape = Shape::Area(&polygon.outer, &polygon.holes);
            if area.uses.contains(&WayUse::Building) {
                buildings.push(shape);
            }
            add_place(&mut places, shape, &area.uses, &area.tags);
        }
    }
    for point in city.points.values() {
        let named = named_place(&point.tags);
        if named || notable_tags(&point.tags) {
            places.push(Place {
                shape: Shape::Point(point.position),
                named,
            });
        }
    }
    build_island(&buildings, places)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Copy)]
struct Place<'a> {
    shape: Shape<'a>,
    named: bool,
}

fn add_place<'a>(
    places: &mut Vec<Place<'a>>,
    shape: Shape<'a>,
    uses: &[WayUse],
    tags: &[(String, String)],
) {
    if uses.contains(&WayUse::WaterArea) || uses.contains(&WayUse::Waterway) {
        return;
    }
    let named = named_place(tags);
    if named
        || notable_tags(tags)
        || uses
            .iter()
            .any(|kind| matches!(kind, WayUse::GreenArea | WayUse::LandArea))
    {
        places.push(Place { shape, named });
    }
}

fn tag<'a>(tags: &'a [(String, String)], name: &str) -> Option<&'a str> {
    tags.iter()
        .find_map(|(key, value)| (key == name).then_some(value.as_str()))
}

fn notable_tags(tags: &[(String, String)]) -> bool {
    ["tourism", "historic"]
        .into_iter()
        .any(|key| tag(tags, key).is_some_and(|value| !matches!(value, "" | "no")))
        || tag(tags, "amenity") == Some("place_of_worship")
        || tag(tags, "shop") == Some("mall")
        || tag(tags, "railway") == Some("station")
}

fn named_place(tags: &[(String, String)]) -> bool {
    ["name", "name:ru", "official_name"].into_iter().any(|key| {
        tag(tags, key).is_some_and(|name| {
            let clean: String = name
                .to_lowercase()
                .chars()
                .map(|ch| match ch {
                    'ё' => 'е',
                    'а'..='я' | 'a'..='z' | '0'..='9' => ch,
                    _ => ' ',
                })
                .collect();
            let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            let notable = [
                "зауральная роща",
                "европа азия",
                "набережная урала",
                "чкалову",
                "караван сарай",
                "каравансарай",
                "гостиный двор",
                "железнодорожный вокзал",
                "никольский собор",
                "драматический театр",
                "салют победа",
                "национальная деревня",
                "оренбургский государственный университет",
            ];
            notable.iter().any(|term| clean.contains(term))
                || clean.split_whitespace().any(|word| word == "огу")
                || (clean.split_whitespace().any(|word| word == "советская")
                    && matches!(tag(tags, "highway"), Some("pedestrian" | "footway")))
        })
    })
}

fn build_island(buildings: &[Shape<'_>], places: Vec<Place<'_>>) -> io::Result<Polygon> {
    let mut seeds = Vec::new();
    let mut extent: Option<Bounds> = None;
    for &shape in buildings {
        let bounds = shape.bounds()?;
        if shape.touches_origin(BUILDING_RADIUS_M) {
            extent = Some(extent.map_or(bounds, |previous| previous.union(bounds)));
            seeds.push(shape);
        }
    }
    let Some(extent) = extent else {
        return Err(invalid("Нет контуров зданий в радиусе острова 20 км"));
    };
    let pad = (BUILDING_BUFFER_M + raster::STEP_M - 1) / raster::STEP_M + COAST_PAD;
    let mut seed_mask = Grid::new(extent.expanded(pad))?;
    for shape in seeds {
        seed_mask.burn(shape)?;
    }
    let mut island = seed_mask.dilated(BUILDING_BUFFER_M)?;
    drop(seed_mask);
    island.cells = dominant_region(island.width, island.height, &island.cells)
        .ok_or_else(|| invalid("Некорректный размер маски крупнейшей застройки"))?;

    let mut island = island.focused(COAST_PAD)?;

    let pending = places
        .into_iter()
        .map(|place| Ok((place, place.shape.bounds()?)))
        .collect::<io::Result<Vec<_>>>()?;
    let pending = attach_places(&mut island, pending)?;

    // The final 200 m buffer can join a listed place across a narrow gap.
    // Test every such place against the same connected city's reach.
    if pending.iter().any(|(place, _)| place.named) {
        let reach = island.dilated(COAST_BUFFER_M)?;
        let mut rest = Vec::new();
        for (place, bounds) in pending {
            if place.named && reach.touches(place.shape, bounds)? {
                island.include(place.shape, bounds.expanded(COAST_PAD))?;
            } else {
                rest.push((place, bounds));
            }
        }
        attach_places(&mut island, rest)?;
    }

    island.smooth_small_notches();
    let mut coast = island.dilated(COAST_BUFFER_M)?;
    drop(island);
    coast.cells = dominant_region(coast.width, coast.height, &coast.cells)
        .ok_or_else(|| invalid("Не удалось замкнуть границу острова"))?;
    contour::polygon(&coast)
}

fn attach_places<'a>(
    island: &mut Grid,
    mut pending: Vec<(Place<'a>, Bounds)>,
) -> io::Result<Vec<(Place<'a>, Bounds)>> {
    loop {
        let before = pending.len();
        let mut rest = Vec::new();
        for (place, bounds) in pending {
            if island.touches(place.shape, bounds)? {
                island.include(place.shape, bounds.expanded(COAST_PAD))?;
            } else {
                rest.push((place, bounds));
            }
        }
        if rest.len() == before {
            return Ok(rest);
        }
        pending = rest;
    }
}
