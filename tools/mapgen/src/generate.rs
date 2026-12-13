//! Build a local tile set from the resolved OSM extract and the city's island outline.

use crate::{
    areas::Polygon,
    chunks::{CHUNK_MM, ChunkId, PointMm},
    extract::CityExtract,
    facade_source::{FacadeSources, OsmBuildingId},
    grading::{Grades, Ground},
    material::{MapMaterial, PAVING_STONES_ROAD},
    meshes::{self, Triangles},
    projected_elevation::ProjectedElevation,
    projection::{HorizontalPoint, OrenburgProjection},
    road::{RoadRibbon, raceway_ribbon, ribbon},
    shoreline::Shoreline,
    tags::{BuildingHeight, RoadWidth, Tags, building_height, road_width},
    terrain::fallback_height,
    terrain_mesh,
    terrarium::TerrariumAtlas,
    tile_builder::Tiles,
    tile_data::{Placement, STREET_LAMP_OSM, TREE_OSM, Tile},
    tile_mesh::WorldVertex,
    ways::WayUse,
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

const ALL_LEVELS: [bool; 3] = [true; 3];
const NEAR_LEVELS: [bool; 3] = [true, true, false];
const NEAR_ONLY: [bool; 3] = [true, false, false];
const ROAD_CLEARANCE_M: f64 = 0.09;

mod building_passage;
mod building_roof;

mod coastal_end;
mod factory_crossing;
/// Derive globally aligned render-only grass coverage from original OSM areas.
pub mod ground_cover;
mod invertor_stop_grade;

mod junction;
mod outer_fringe;

mod shore_band;

mod street_lamps;
mod verified_paving_gap;
mod woodland;

use junction::Junctions;

/// Deterministic output together with source IDs that need geometry review.
pub struct CityBuild {
    /// Fully partitioned 256 m map tiles.
    pub tiles: Vec<Tile>,
    /// Length by OSM road class after cropping to the coastline.
    pub road_lengths_m: BTreeMap<String, f64>,
    /// Source buildings for which at least one polygon generated geometry.
    pub buildings: usize,
    /// Generated buildings that use an estimated total height.
    pub estimated_heights: usize,
    /// Extraction and geometry errors keyed by source object.
    pub issues: Vec<String>,
    /// Original elevation source and measured datum when enabled.
    pub elevation: Option<ElevationDatum>,
}

/// Measured source heights used to place the urban Ural at game water level zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElevationDatum {
    /// Identity of all exact Terrarium tiles used to build the atlas.
    pub input_sha256: String,
    /// Median recorded absolute elevation in the channel.
    pub reference_m: f64,
    /// Inclusive lowest and highest contributing sample.
    pub bounds_m: [f64; 2],
    /// Number of usable points in the channel.
    pub samples: usize,
    /// Original OSM way IDs containing the sampled Ural centreline.
    pub way_ids: Vec<i64>,
}

struct Generator<'a> {
    tiles: Tiles,
    shore: Shoreline,
    grades: Grades,
    roads: BTreeMap<String, f64>,
    buildings: usize,
    estimated_heights: usize,
    issues: Vec<String>,
    raceway_areas: Vec<(&'static str, i64, Polygon)>,
    elevation: Option<ProjectedElevation>,
    junctions: Junctions,
    invertor_join: Option<invertor_join::Join>,
    verified_coastal_end: bool,
    coastal_approach: Option<coastal_end::Approach>,
    lamp_candidates: Vec<street_lamps::Candidate>,
    facades: Option<&'a mut FacadeSources>,
}

/// Generate the first city geometry from original positions and their tags.
pub fn generate(city: &CityExtract, island: &Polygon) -> io::Result<CityBuild> {
    generate_inner(city, island, None, None)
}

/// Generate the same city on the secured open elevation atlas.
pub fn generate_elevated(
    city: &CityExtract,
    island: &Polygon,
    atlas: &TerrariumAtlas,
    input_sha256: &str,
) -> io::Result<CityBuild> {
    generate_inner(city, island, Some((atlas, input_sha256)), None)
}

/// Generate city tiles and retain original building inputs before tile clipping.
pub fn generate_with_facades(
    city: &CityExtract,
    island: &Polygon,
) -> io::Result<(CityBuild, FacadeSources)> {
    let mut facades = FacadeSources::default();
    let build = generate_inner(city, island, None, Some(&mut facades))?;
    Ok((build, facades))
}

/// Generate the elevated city and retain original building inputs before tile clipping.
pub fn generate_elevated_with_facades(
    city: &CityExtract,
    island: &Polygon,
    atlas: &TerrariumAtlas,
    input_sha256: &str,
) -> io::Result<(CityBuild, FacadeSources)> {
    let mut facades = FacadeSources::default();
    let build = generate_inner(
        city,
        island,
        Some((atlas, input_sha256)),
        Some(&mut facades),
    )?;
    Ok((build, facades))
}

fn generate_inner(
    city: &CityExtract,
    island: &Polygon,
    atlas: Option<(&TerrariumAtlas, &str)>,
    facades: Option<&mut FacadeSources>,
) -> io::Result<CityBuild> {
    let water = polygons_by_use(city, |uses, _| uses.contains(&WayUse::WaterArea));
    let green = Cover::new(green_polygons(city));
    let shore = Shoreline::new(island, &water).map_err(invalid)?;
    let (elevation, datum) = if let Some((atlas, input_sha256)) = atlas {
        let datum = ural_datum(city, &shore, atlas, input_sha256)?;
        let elevation =
            ProjectedElevation::build(island_extent(island), datum.reference_m, |lat, lon| {
                atlas.sample_geographic(lat, lon).ok()
            })?;
        (Some(elevation), Some(datum))
    } else {
        (None, None)
    };
    let invertor_join = invertor_join::Join::for_city(city, |point| {
        base_height(&shore, elevation.as_ref(), point).map(|height| height + ROAD_CLEARANCE_M)
    })?;
    let mut build = Generator {
        tiles: Tiles::default(),
        shore,
        grades: Grades::default(),
        roads: BTreeMap::new(),
        buildings: 0,
        estimated_heights: 0,
        issues: city.incomplete.clone(),
        raceway_areas: Vec::new(),
        elevation,
        junctions: Junctions::new(city)?,
        invertor_join,
        verified_coastal_end: coastal_end::matches_source(city),
        coastal_approach: None,
        lamp_candidates: Vec::new(),
        facades,
    };
    for (&id, way) in &city.ways {
        let tags = borrowed(&way.tags);
        let shape = &way.geometry;
        if shape.uses.iter().copied().any(WayUse::requires_closed_way)
            && !outer_fringe::mostly_outside(city.header.timestamp, shape, &build.shore)
        {
            let polygon = Polygon {
                outer: shape.positions.clone(),
                holes: Vec::new(),
            };
            build.area(OsmBuildingId::Way(id), &[polygon], &shape.uses, &tags)?;
        }
        for usage in &shape.uses {
            match usage {
                WayUse::Road => build.street(id, &shape.positions, &tags)?,
                WayUse::Rail => build.rail(id, &shape.positions, &tags)?,
                _ => {}
            }
        }
    }
    for (&id, relation) in &city.areas {
        let tags = borrowed(&relation.tags);
        build.area(
            OsmBuildingId::Relation(id),
            &relation.polygons,
            &relation.uses,
            &tags,
        )?;
    }
    std::mem::take(&mut build.junctions).emit(&mut build.tiles)?;
    if let Some(join) = build.invertor_join.take() {
        join.emit(&mut build.tiles)?;
    }
    build.close_verified_paving_gap(city)?;
    let ground = std::mem::take(&mut build.grades).ground();
    build.finish_raceway_areas(&ground);
    build.terrain(island, &ground, &green)?;
    for (&id, point) in &city.points {
        let tags = borrowed(&point.tags);
        if let Some(kind) = placement_kind(&tags)
            && build.shore.within_island(point.position)
        {
            let y = graded_height(
                &build.shore,
                build.elevation.as_ref(),
                &ground,
                point.position,
            )
            .ok_or_else(|| invalid("Нет высоты объекта"))?;
            build.tiles.object(Placement {
                osm_id: id,
                kind,
                point: vertex(point.position, y)?,
            })?;
        }
    }
    let authored_lamps = city.points.values().filter_map(|point| {
        (placement_kind(&borrowed(&point.tags)) == Some(STREET_LAMP_OSM)).then_some(point.position)
    });
    street_lamps::place(build.lamp_candidates, authored_lamps, &mut build.tiles)?;
    woodland::place(city, &mut build.tiles)?;
    let mut tiles = build.tiles.into_tiles();
    building_passage::apply(city, &mut tiles)?;
    factory_crossing::apply(city, &mut tiles)?;
    invertor_stop_grade::apply(city, &mut tiles)?;
    build.issues.sort_unstable();
    build.issues.dedup();
    Ok(CityBuild {
        tiles,
        road_lengths_m: build.roads,
        buildings: build.buildings,
        estimated_heights: build.estimated_heights,
        issues: build.issues,
        elevation: datum,
    })
}

impl Generator<'_> {
    fn terrain(&mut self, island: &Polygon, ground: &Ground, green: &Cover) -> io::Result<()> {
        let (low, high) = tile_bounds(island)?;
        let edge = Shoreline::new(island, &[]).map_err(invalid)?;
        let terrain = shore_band::select(low, high, |id| {
            edge.signed_distance(HorizontalPoint {
                x_m: (f64::from(id.x) + 0.5) * CHUNK_MM as f64 * 0.001,
                z_m: (f64::from(id.z) + 0.5) * CHUNK_MM as f64 * 0.001,
            })
        });
        for shore_band::TerrainTile { id, restored } in terrain {
            let levels = terrain_mesh::mesh(id, |point| {
                graded_height(&self.shore, self.elevation.as_ref(), ground, point)
            })?;
            if restored && levels[0].iter().flatten().any(|vertex| vertex[1] >= 0) {
                return Err(invalid(format!(
                    "Восстановленный морской тайл {id:?} выходит на сушу"
                )));
            }
            let material = |triangle| green.terrain_material(triangle);
            if id == coastal_end::APPROACH_TILE
                && let Some(approach) = &self.coastal_approach
                && let Some(refined) = approach.terrain(&levels)?
            {
                self.tiles
                    .terrain_refined(id, refined, Some(levels), material)?;
            } else {
                self.tiles.terrain(id, levels, material)?;
            }
        }
        Ok(())
    }

    fn area(
        &mut self,
        source: OsmBuildingId,
        polygons: &[Polygon],
        uses: &[WayUse],
        tags: Tags<'_>,
    ) -> io::Result<()> {
        let (source_kind, id) = match source {
            OsmBuildingId::Way(id) => ("way", id),
            OsmBuildingId::Relation(id) => ("relation", id),
        };
        if uses.contains(&WayUse::RacewayArea) {
            self.raceway_areas.extend(
                polygons
                    .iter()
                    .cloned()
                    .map(|polygon| (source_kind, id, polygon)),
            );
        }
        if !uses.contains(&WayUse::Building) && !uses.contains(&WayUse::BuildingPart) {
            return Ok(());
        }
        let height = building_height(tags);
        let mut placed = false;
        for (polygon_index, polygon) in polygons.iter().enumerate() {
            if !polygon
                .outer
                .iter()
                .any(|&point| self.shore.within_island(point))
            {
                continue;
            }
            let mut elevations = polygon
                .outer
                .iter()
                .take(polygon.outer.len().saturating_sub(1))
                .filter_map(|&point| base_height(&self.shore, self.elevation.as_ref(), point))
                .collect::<Vec<_>>();
            elevations.sort_unstable_by(f64::total_cmp);
            let base = *elevations
                .get(elevations.len() / 2)
                .ok_or_else(|| invalid("Нет высоты фундамента"))?;
            let embed = if height.bottom == 0.0 { 0.4 } else { 0.0 };
            let extended = BuildingHeight {
                top: height.top + embed,
                ..height
            };
            let (walls, roof) = building_roof::envelope(polygon, tags, height, base, embed)
                .map_or_else(
                    || {
                        (
                            meshes::walls(polygon, extended, base - embed),
                            meshes::horizontal_fill(polygon, base + height.top),
                        )
                    },
                    |(walls, roof)| (Some(walls), Ok(roof)),
                );
            match (walls, roof) {
                (Some(walls), Ok(roof)) => {
                    if let Some(facades) = self.facades.as_deref_mut()
                        && let (Some(wall), Some(roof_y_mm)) = (
                            walls.first(),
                            roof.iter().flatten().map(|point| point[1]).max(),
                        )
                    {
                        facades.retain(
                            source,
                            polygon_index,
                            polygon,
                            tags,
                            base,
                            [wall[0][1], wall[1][1], roof_y_mm],
                        );
                    }
                    if height.bottom == 0.0 {
                        self.grades.foundation(polygon, base);
                    }
                    self.add(walls, MapMaterial::BuildingWall, ALL_LEVELS, true)?;
                    self.add(roof, MapMaterial::BuildingRoof, ALL_LEVELS, true)?;
                    placed = true;
                }
                (walls, roof) => {
                    let reason = roof
                        .err()
                        .map_or_else(|| "нет стен".to_owned(), |error| error.to_string());
                    self.issues.push(format!(
                        "{source_kind} {id}: здание, {reason}, walls={}",
                        walls.is_some()
                    ));
                }
            }
        }
        if placed && uses.contains(&WayUse::Building) {
            self.buildings += 1;
            self.estimated_heights += usize::from(!height.tagged);
        }
        Ok(())
    }

    fn finish_raceway_areas(&mut self, ground: &Ground) {
        for (source_kind, id, polygon) in std::mem::take(&mut self.raceway_areas) {
            let whole = std::iter::once(&polygon.outer)
                .chain(&polygon.holes)
                .all(|ring| {
                    self.shore
                        .clip_to_island(ring)
                        .is_some_and(|runs| runs.len() == 1 && runs[0] == *ring)
                });
            if !whole {
                self.issues.push(format!(
                    "{source_kind} {id}: контур трассы пересекает берег"
                ));
                continue;
            }
            let height = |point| graded_height(&self.shore, self.elevation.as_ref(), ground, point);
            if let Err(error) = insert_raceway_area(&mut self.tiles, &polygon, height) {
                self.issues
                    .push(format!("{source_kind} {id}: контур трассы, {error}"));
            }
        }
    }

    fn street(&mut self, id: i64, source: &[HorizontalPoint], tags: Tags<'_>) -> io::Result<()> {
        let Some(class) = value(tags, "highway") else {
            return Ok(());
        };
        let Some(width) = road_width(tags, true) else {
            self.issues
                .push(format!("way {id}: неизвестный дорожный класс {class}"));
            return Ok(());
        };
        let runs = self
            .shore
            .clip_to_island(source)
            .ok_or_else(|| invalid("Некорректная дорога"))?;
        let build_ribbon = if class == "raceway" {
            raceway_ribbon
        } else {
            ribbon
        };
        for run in runs {
            let Some(strip) = build_ribbon(&densify(&run), width.carriageway) else {
                self.issues
                    .push(format!("way {id}: не строится поперечник дороги"));
                continue;
            };
            if !flag(tags, "tunnel") {
                let bridge = flag(tags, "bridge");
                let mut profile = self.linear_profile(&strip, bridge)?;
                if let Some(join) = &self.invertor_join {
                    join.grade(id, &mut profile);
                }
                let carriageway = profile.strip(0.0, 1.0, 0.0)?;
                self.junctions.record_road(id, &carriageway);
                let material = if matches!(id, 236_383_487 | 38_614_091 | 188_858_637)
                    && class == "pedestrian"
                    && value(tags, "surface") == Some("paving_stones")
                {
                    PAVING_STONES_ROAD
                } else {
                    MapMaterial::Road as u16
                };
                for face in carriageway {
                    if !self
                        .invertor_join
                        .as_mut()
                        .is_some_and(|join| join.defer(id, face))
                    {
                        self.tiles.triangle(face, material, ALL_LEVELS, true)?;
                    }
                }
                let [left, right] = width.sidewalks;
                if !bridge {
                    profile.grade(&mut self.grades, width.carriageway * 0.5 + left.max(right));
                    if let Some(priority) = street_lamps::priority(class, tags) {
                        street_lamps::collect(
                            &mut self.lamp_candidates,
                            id,
                            &profile,
                            width,
                            priority,
                        )?;
                    }
                }
                let ratio = |sidewalk| sidewalk / width.carriageway;
                let curb = f64::from(junction::CURB_MM) * 0.001;
                if left > 0.0 {
                    self.sidewalk(id, profile.strip(-ratio(left), 0.0, curb)?)?;
                }
                if right > 0.0 {
                    self.sidewalk(id, profile.strip(1.0, 1.0 + ratio(right), curb)?)?;
                }
                self.markings(id, &profile, width)?;
                self.finish_coastal_end(id, &run, &profile, width.carriageway)?;
            }
            for segment in run.windows(2) {
                self.tiles
                    .minimap_edge([point_mm(segment[0])?, point_mm(segment[1])?])?;
            }
            *self.roads.entry(class.to_owned()).or_default() += strip.length_m;
        }
        Ok(())
    }

    fn sidewalk(&mut self, way: i64, faces: Triangles) -> io::Result<()> {
        for face in faces {
            if !self.junctions.defer_sidewalk(way, face) {
                self.tiles
                    .triangle(face, MapMaterial::Sidewalk as u16, NEAR_LEVELS, true)?;
            }
        }
        Ok(())
    }

    fn rail(&mut self, id: i64, source: &[HorizontalPoint], tags: Tags<'_>) -> io::Result<()> {
        if flag(tags, "tunnel") || value(tags, "railway") == Some("subway") {
            return Ok(());
        }
        let gauge = value(tags, "gauge")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| (600..=2100).contains(value))
            .map_or(1.52, |mm| f64::from(mm) * 0.001);
        let runs = self
            .shore
            .clip_to_island(source)
            .ok_or_else(|| invalid("Некорректный путь ЖД"))?;
        for run in runs {
            if let Some(strip) = ribbon(&densify(&run), gauge + 0.85) {
                let bridge = flag(tags, "bridge");
                let profile = self.linear_profile(&strip, bridge)?;
                if !bridge {
                    profile.grade(&mut self.grades, (gauge + 0.85) * 0.5);
                }
                self.add(
                    profile.strip(0.0, 1.0, 0.0)?,
                    MapMaterial::Rail,
                    ALL_LEVELS,
                    true,
                )?;
            } else {
                self.issues
                    .push(format!("way {id}: не строится поперечник ЖД"));
            }
        }
        Ok(())
    }

    fn linear_profile(&self, strip: &RoadRibbon, bridge: bool) -> io::Result<LinearProfile> {
        let mut stations = Vec::with_capacity(strip.stations.len());
        let mut distance = 0.0;
        let mut previous = None;
        for station in &strip.stations {
            let center = lerp(station.left, station.right, 0.5);
            if let Some(a) = previous {
                distance += length(a, center);
            }
            let base = base_height(&self.shore, self.elevation.as_ref(), center)
                .ok_or_else(|| invalid("Нет высоты дороги"))?;
            stations.push(Section {
                left: station.left,
                right: station.right,
                base: base + ROAD_CLEARANCE_M,
                distance,
            });
            previous = Some(center);
        }
        if bridge && let (Some(first), Some(last)) = (stations.first(), stations.last()) {
            let start = first.base;
            let end = last.base;
            let span = last.distance;
            if span > 0.0 {
                for section in &mut stations {
                    let fraction = section.distance / span;
                    let approach = section.distance.min(span - section.distance).max(0.0);
                    let clearance = (approach / 16.0).min(1.0) * 3.0;
                    section.base = section
                        .base
                        .max(start + (end - start) * fraction + clearance);
                }
            }
        }
        Ok(LinearProfile(stations))
    }

    fn markings(&mut self, id: i64, profile: &LinearProfile, width: RoadWidth) -> io::Result<()> {
        if width.lanes < 2 || width.carriageway < 3.0 || width.lanes > 16 {
            return Ok(());
        }
        let line_half_width = 0.065 / width.carriageway;
        for divider in 1..width.lanes {
            let at = f64::from(divider) / f64::from(width.lanes);
            let paint = profile.strip(at - line_half_width, at + line_half_width, 0.005)?;
            for face in paint {
                if !self
                    .invertor_join
                    .as_mut()
                    .is_some_and(|join| join.defer_marking(id, face))
                {
                    self.tiles
                        .triangle(face, MapMaterial::RoadMarking as u16, NEAR_ONLY, false)?;
                }
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        triangles: Triangles,
        material: MapMaterial,
        lod: [bool; 3],
        collision: bool,
    ) -> io::Result<()> {
        for triangle in triangles {
            self.tiles
                .triangle(triangle, material as u16, lod, collision)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Section {
    left: HorizontalPoint,
    right: HorizontalPoint,
    base: f64,
    distance: f64,
}

struct LinearProfile(Vec<Section>);

impl LinearProfile {
    fn grade(&self, grades: &mut Grades, half_width: f64) {
        for &[a, b] in self.0.array_windows() {
            grades.road(
                lerp(a.left, a.right, 0.5),
                lerp(b.left, b.right, 0.5),
                [a.base - ROAD_CLEARANCE_M, b.base - ROAD_CLEARANCE_M],
                half_width,
            );
        }
    }

    fn strip(&self, left: f64, right: f64, offset: f64) -> io::Result<Triangles> {
        let pair = |section: Section| {
            let height = section.base + offset;
            Ok::<_, io::Error>([
                vertex(lerp(section.left, section.right, left), height)?,
                vertex(lerp(section.left, section.right, right), height)?,
            ])
        };
        let mut result = Vec::with_capacity(self.0.len().saturating_sub(1) * 2);
        for segment in self.0.windows(2) {
            let [a, b] = pair(segment[0])?;
            let [d, c] = pair(segment[1])?;
            result.extend([[a, b, c], [a, c, d]]);
        }
        Ok(result)
    }
}

fn graded_height(
    shore: &Shoreline,
    elevation: Option<&ProjectedElevation>,
    ground: &Ground,
    point: HorizontalPoint,
) -> Option<f64> {
    let distance = shore.signed_distance(point)?;
    let base = elevation.map_or_else(
        || fallback_height(point, distance),
        |grid| grid.height(point, distance),
    )?;
    Some(ground.height(point, base, distance))
}

fn base_height(
    shore: &Shoreline,
    elevation: Option<&ProjectedElevation>,
    point: HorizontalPoint,
) -> Option<f64> {
    if let Some(grid) = elevation {
        grid.height(point, shore.signed_distance(point)?)
    } else {
        shore.height(point)
    }
}

fn island_extent(island: &Polygon) -> [HorizontalPoint; 2] {
    let mut low = HorizontalPoint {
        x_m: f64::INFINITY,
        z_m: f64::INFINITY,
    };
    let mut high = HorizontalPoint {
        x_m: f64::NEG_INFINITY,
        z_m: f64::NEG_INFINITY,
    };
    for point in &island.outer {
        low.x_m = low.x_m.min(point.x_m);
        low.z_m = low.z_m.min(point.z_m);
        high.x_m = high.x_m.max(point.x_m);
        high.z_m = high.z_m.max(point.z_m);
    }
    [low, high]
}

fn ural_datum(
    city: &CityExtract,
    shore: &Shoreline,
    atlas: &TerrariumAtlas,
    input_sha256: &str,
) -> io::Result<ElevationDatum> {
    const CITY_RADIUS_M: f64 = 5_500.0;
    const INTERIOR_DEPTH_M: f64 = 18.0;
    let projection = OrenburgProjection::default();
    let mut heights = Vec::new();
    let mut way_ids = BTreeSet::new();
    for (&id, way) in &city.ways {
        if !way.geometry.uses.contains(&WayUse::Waterway) {
            continue;
        }
        let tags = borrowed(&way.tags);
        if value(&tags, "waterway") != Some("river")
            || ![value(&tags, "name"), value(&tags, "name:ru")].contains(&Some("Урал"))
        {
            continue;
        }
        for segment in way.geometry.positions.windows(2) {
            let a = segment[0];
            let b = segment[1];
            let steps = (length(a, b) / 24.0).ceil().clamp(1.0, 2_100.0) as usize;
            for index in 0..steps {
                let point = lerp(a, b, index as f64 / steps as f64);
                if point.x_m.hypot(point.z_m) > CITY_RADIUS_M
                    || !shore.within_island(point)
                    || !shore
                        .signed_distance(point)
                        .is_some_and(|d| d <= -INTERIOR_DEPTH_M)
                {
                    continue;
                }
                if let Some([lat, lon]) = projection.unproject_local(point)
                    && let Ok(height) = atlas.sample_geographic(lat, lon)
                {
                    heights.push(height);
                    way_ids.insert(id);
                }
            }
        }
    }
    if heights.len() < 8 {
        return Err(invalid(
            "Недостаточно точных измерений русла Урала для высотной привязки",
        ));
    }
    heights.sort_unstable_by(f64::total_cmp);
    Ok(ElevationDatum {
        input_sha256: input_sha256.to_owned(),
        reference_m: heights[heights.len() / 2],
        bounds_m: [heights[0], heights[heights.len() - 1]],
        samples: heights.len(),
        way_ids: way_ids.into_iter().collect(),
    })
}

fn insert_raceway_area(
    tiles: &mut Tiles,
    polygon: &Polygon,
    mut height: impl FnMut(HorizontalPoint) -> Option<f64>,
) -> io::Result<()> {
    let mut triangles = meshes::horizontal_fill(polygon, 0.0)?;
    for vertex in triangles.iter_mut().flatten() {
        let point = HorizontalPoint {
            x_m: f64::from(vertex[0]) * 0.001,
            z_m: f64::from(vertex[2]) * 0.001,
        };
        vertex[1] = height(point)
            .and_then(|base| meshes::elevation(base + ROAD_CLEARANCE_M))
            .ok_or_else(|| invalid("Нет высоты контура трассы"))?;
    }
    for triangle in triangles {
        tiles.triangle(triangle, MapMaterial::Road as u16, ALL_LEVELS, true)?;
    }
    Ok(())
}

fn polygons_by_use(
    city: &CityExtract,
    include: impl Fn(&[WayUse], &[(String, String)]) -> bool,
) -> Vec<Polygon> {
    let ways = city
        .ways
        .values()
        .filter(|way| {
            way.geometry
                .uses
                .iter()
                .any(|kind| kind.requires_closed_way())
                && include(&way.geometry.uses, &way.tags)
        })
        .map(|way| Polygon {
            outer: way.geometry.positions.clone(),
            holes: Vec::new(),
        });
    let relations = city
        .areas
        .values()
        .filter(|entry| include(&entry.uses, &entry.tags))
        .flat_map(|entry| entry.polygons.iter().cloned());
    ways.chain(relations).collect()
}

fn green_polygons(city: &CityExtract) -> Vec<Polygon> {
    polygons_by_use(city, |uses, tags| {
        uses.contains(&WayUse::GreenArea)
            || tags.iter().any(|(key, value)| {
                key == "leisure"
                    && matches!(value.as_str(), "park" | "garden" | "recreation_ground")
            })
    })
}

type CoverBounds = GeomWithData<Rectangle<[f64; 2]>, Polygon>;

struct Cover(RTree<CoverBounds>);

impl Cover {
    fn new(polygons: Vec<Polygon>) -> Self {
        let entries = polygons.into_iter().map(|polygon| {
            let points = polygon
                .outer
                .iter()
                .map(|point| [point.x_m, point.z_m])
                .collect::<Vec<_>>();
            let bounds = AABB::from_points(&points);
            GeomWithData::new(Rectangle::from_aabb(bounds), polygon)
        });
        Self(RTree::bulk_load(entries.collect()))
    }

    fn terrain_material(&self, triangle: [WorldVertex; 3]) -> MapMaterial {
        if triangle.iter().any(|vertex| vertex[1] <= 0) {
            return MapMaterial::Terrain;
        }
        let center = |axis| {
            triangle
                .iter()
                .map(|point| f64::from(point[axis]))
                .sum::<f64>()
                / 3000.0
        };
        let [x_m, z_m] = [center(0), center(2)];
        let envelope = AABB::from_point([x_m, z_m]);
        let point = HorizontalPoint { x_m, z_m };
        if self
            .0
            .locate_in_envelope_intersecting(envelope)
            .any(|area| area.data.contains(point))
        {
            MapMaterial::Green
        } else {
            MapMaterial::Terrain
        }
    }
}

fn densify(points: &[HorizontalPoint]) -> Vec<HorizontalPoint> {
    let mut result = Vec::new();
    for segment in points.windows(2) {
        let a = segment[0];
        let b = segment[1];
        let pieces = (length(a, b) / 8.0).ceil().max(1.0) as u32;
        result.push(a);
        result.extend((1..pieces).map(|step| lerp(a, b, f64::from(step) / f64::from(pieces))));
    }
    result.extend(points.last().copied());
    result
}

fn length(a: HorizontalPoint, b: HorizontalPoint) -> f64 {
    (b.x_m - a.x_m).hypot(b.z_m - a.z_m)
}

fn lerp(a: HorizontalPoint, b: HorizontalPoint, fraction: f64) -> HorizontalPoint {
    HorizontalPoint {
        x_m: (b.x_m - a.x_m).mul_add(fraction, a.x_m),
        z_m: (b.z_m - a.z_m).mul_add(fraction, a.z_m),
    }
}

fn tile_bounds(polygon: &Polygon) -> io::Result<(ChunkId, ChunkId)> {
    let mut low = ChunkId {
        x: i32::MAX,
        z: i32::MAX,
    };
    let mut high = ChunkId {
        x: i32::MIN,
        z: i32::MIN,
    };
    for &point in &polygon.outer {
        let cell = ChunkId::containing(point_mm(point)?);
        low.x = low.x.min(cell.x - 2);
        low.z = low.z.min(cell.z - 2);
        high.x = high.x.max(cell.x + 2);
        high.z = high.z.max(cell.z + 2);
    }
    Ok((low, high))
}

fn value<'a>(tags: Tags<'a>, name: &str) -> Option<&'a str> {
    tags.iter()
        .find_map(|&(key, value)| (key == name).then_some(value))
}

fn flag(tags: Tags<'_>, name: &str) -> bool {
    value(tags, name).is_some_and(|value| !matches!(value, "" | "no" | "0" | "false"))
}

fn placement_kind(tags: Tags<'_>) -> Option<u16> {
    if let Some(kind) = match value(tags, "highway") {
        Some("traffic_signals") => Some(1),
        Some("street_lamp") => Some(STREET_LAMP_OSM),
        Some("bus_stop") => Some(4),
        Some("crossing") => Some(5),
        Some("stop") => Some(6),
        _ => None,
    } {
        return Some(kind);
    }
    if value(tags, "traffic_sign").is_some() {
        return Some(2);
    }
    match value(tags, "amenity") {
        Some("bench") => Some(7),
        Some("waste_basket") => Some(8),
        _ => match value(tags, "natural") {
            Some("tree") => Some(TREE_OSM),
            _ => None,
        },
    }
}

fn borrowed(tags: &[(String, String)]) -> Vec<(&str, &str)> {
    tags.iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

fn point_mm(point: HorizontalPoint) -> io::Result<PointMm> {
    PointMm::from_projection(point).ok_or_else(|| invalid("Некорректная координата меша"))
}

fn vertex(point: HorizontalPoint, height: f64) -> io::Result<WorldVertex> {
    let point = point_mm(point)?;
    let height = meshes::elevation(height).ok_or_else(|| invalid("Некорректная высота меша"))?;
    Ok([point.x, height, point.z])
}

fn invalid(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

mod invertor_join;
