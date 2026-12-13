//! Convert the vetted regional PBF into a deterministic, resolved city extract.

mod places;

use crate::{
    areas::{Polygon, crop_area},
    cutout::way_touches_area,
    node_index::{NodeError, NodeIndex, NodePosition},
    pbf_body::{MemberKind, Primitive, Relation, Tag, decode_primitive_block},
    pbf_stream::{Block, SnapshotHeader, SnapshotReader},
    pbf_wire::invalid,
    projection::{HorizontalPoint, OrenburgProjection},
    rings::MemberWay,
    ways::{ResolvedWay, WayUse, classify, crop_way},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Seek, SeekFrom},
};

/// The region's selected geometry and original OSM attributes.
pub struct CityExtract {
    /// Source-reported snapshot timestamp.
    pub header: SnapshotHeader,
    /// Count of source nodes indexed in the first pass.
    pub source_node_count: usize,
    /// Direct linear and polygonal OSM ways.
    pub ways: BTreeMap<i64, TaggedWay>,
    /// Multipolygon relations by source ID.
    pub areas: BTreeMap<i64, TaggedArea>,
    /// Nodes with attributes in the extraction circle.
    pub points: BTreeMap<i64, TaggedPoint>,
    /// Source features with geometry defects, by source type and ID.
    pub incomplete: Vec<String>,
}

/// Resolved geometry and source attributes of an OSM way.
pub struct TaggedWay {
    /// Original way with its projected positions.
    pub geometry: ResolvedWay,
    /// Original tag pairs.
    pub tags: Vec<(String, String)>,
}

/// Resolved polygons of one source relation.
pub struct TaggedArea {
    /// Identified uses of the relation's geometry.
    pub uses: Vec<WayUse>,
    /// Selected outer and inner rings.
    pub polygons: Vec<Polygon>,
    /// Original relation tags.
    pub tags: Vec<(String, String)>,
}

/// A projected OSM node with attributes.
pub struct TaggedPoint {
    /// Original projected position.
    pub position: HorizontalPoint,
    /// Original tag pairs.
    pub tags: Vec<(String, String)>,
}

struct AreaMembership {
    uses: Vec<WayUse>,
    outer: Vec<i64>,
    inner: Vec<i64>,
    unsupported: bool,
    tags: Vec<(String, String)>,
}

/// Read and resolve a validated snapshot. Pass one indexes nodes and area membership.
/// Pass two keeps complete retained ways and assembles the relevant multipolygons.
pub fn extract_snapshot(source: impl Read + Seek) -> io::Result<CityExtract> {
    extract(source, Selection::Geometry)
}

/// Read labelled streets, commercial and medical sites and urban districts.
/// This lighter index includes POI outlines without a building tag. It is
/// intended for labels only and cannot be used to rebuild physics geometry.
pub fn extract_labels(source: impl Read + Seek) -> io::Result<CityExtract> {
    extract(source, Selection::Labels)
}

/// Collect building footprints and residential districts within the label buffer.
/// For the supplemental window catalogue only. Does not rebuild the city mesh.
pub fn extract_housing(source: impl Read + Seek) -> io::Result<CityExtract> {
    extract(source, Selection::Housing)
}

/// Keep all local roads (including unnamed paths) and open watercourses.
pub fn extract_cartography(source: impl Read + Seek) -> io::Result<CityExtract> {
    extract(source, Selection::Cartography)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Geometry,
    Labels,
    Housing,
    Cartography,
}

impl Selection {
    fn uses(self, tags: &[(&str, &str)]) -> Vec<WayUse> {
        match self {
            Self::Geometry => classify(tags),
            Self::Labels => places::classify(tags),
            Self::Cartography => classify(tags)
                .into_iter()
                .filter(|kind| matches!(kind, WayUse::Road | WayUse::Waterway))
                .collect(),
            Self::Housing => {
                let mut uses = Vec::new();
                if tags
                    .iter()
                    .any(|&(key, value)| key == "building" && value != "no")
                {
                    uses.push(WayUse::Building);
                }
                if tags.contains(&("landuse", "residential")) {
                    uses.push(WayUse::LandArea);
                }
                if tags.iter().any(|&(key, value)| {
                    key == "highway"
                        && matches!(
                            value,
                            "residential"
                                | "living_street"
                                | "tertiary"
                                | "secondary"
                                | "primary"
                                | "unclassified"
                        )
                }) {
                    uses.push(WayUse::Road);
                }
                uses
            }
        }
    }
}

fn extract(mut source: impl Read + Seek, selection: Selection) -> io::Result<CityExtract> {
    let local = selection != Selection::Geometry;
    let projection = OrenburgProjection::default();
    let mut raw_nodes = Vec::new();
    let mut relations = BTreeMap::new();
    let mut points = BTreeMap::new();
    let header = visit_snapshot(&mut source, |primitive| {
        match primitive {
            Primitive::Node(node) if node.visible => {
                let location = NodePosition {
                    id: node.id,
                    latitude: node.location.lat,
                    longitude: node.location.lon,
                };
                if local && !places::in_buffer(location) {
                    return Ok(());
                }
                raw_nodes.push(location);
                if !node.tags.is_empty()
                    && let Some(position) = projection.project(
                        location.latitude as f64 * 1e-9,
                        location.longitude as f64 * 1e-9,
                    )
                    && way_touches_area(&[position])
                {
                    points.insert(
                        node.id,
                        TaggedPoint {
                            position,
                            tags: own_tags(&text_tags(node.tags)?),
                        },
                    );
                }
            }
            Primitive::Relation(relation) if relation.visible => {
                if let Some(area) = membership(relation, selection)?
                    && relations.insert(relation.id, area).is_some()
                {
                    return Err(invalid("Повторный ID отношения в снимке OSM"));
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    let nodes = NodeIndex::new(raw_nodes).map_err(node_error)?;
    let wanted: BTreeSet<_> = relations
        .values()
        .flat_map(|area| area.outer.iter().chain(&area.inner))
        .copied()
        .collect();
    let mut member_ways = BTreeMap::new();
    let mut ways = BTreeMap::new();
    let mut incomplete = Vec::new();
    let second_header = visit_snapshot(&mut source, |primitive| {
        let Primitive::Way(way) = primitive else {
            return Ok(());
        };
        if !way.visible || (local && way.refs.first().and_then(|id| nodes.get(*id)).is_none()) {
            return Ok(());
        }
        if wanted.contains(&way.id) && member_ways.insert(way.id, way.refs.to_vec()).is_some() {
            return Err(invalid("Повторный ID части отношения в снимке OSM"));
        }
        if way.tags.is_empty() {
            return Ok(());
        }
        let current_tags = text_tags(way.tags)?;
        let cropped = if local {
            places::crop(
                way.id,
                way.refs,
                selection.uses(&current_tags),
                &nodes,
                &projection,
            )
        } else {
            crop_way(way.id, way.refs, &current_tags, &nodes, &projection)
        };
        match cropped {
            Ok(Some(geometry)) => {
                if ways
                    .insert(
                        way.id,
                        TaggedWay {
                            geometry,
                            tags: own_tags(&current_tags),
                        },
                    )
                    .is_some()
                {
                    return Err(invalid("Повторный ID пути в снимке OSM"));
                }
            }
            Ok(None) => {}
            Err(problem) => incomplete.push(format!("way {}: {problem:?}", way.id)),
        }
        Ok(())
    })?;
    if second_header != header {
        return Err(invalid("Исходный снимок OSM изменился между проходами"));
    }
    let mut areas = BTreeMap::new();
    for (id, relation) in relations {
        if local && !relation.outer.iter().any(|id| member_ways.contains_key(id)) {
            continue;
        }
        if relation.unsupported {
            incomplete.push(format!("relation {id}: неподдерживаемое вложенное кольцо"));
            continue;
        }
        let resolved = (|| {
            let outer = ring_members(&member_ways, &relation.outer)?;
            let inner = ring_members(&member_ways, &relation.inner)?;
            crop_area(&outer, &inner, &nodes, &projection).map_err(|error| format!("{error:?}"))
        })();
        match resolved {
            Ok(polygons) if !polygons.is_empty() => {
                for way in relation.outer {
                    if let Some(candidate) = ways.get_mut(&way) {
                        candidate
                            .geometry
                            .uses
                            .retain(|kind| !relation.uses.contains(kind));
                    }
                }
                areas.insert(
                    id,
                    TaggedArea {
                        uses: relation.uses,
                        polygons,
                        tags: relation.tags,
                    },
                );
            }
            Ok(_) => {}
            Err(problem) => incomplete.push(format!("relation {id}: {problem}")),
        }
    }
    ways.retain(|_, candidate| !candidate.geometry.uses.is_empty());
    incomplete.sort_unstable();
    Ok(CityExtract {
        header,
        source_node_count: nodes.len(),
        ways,
        areas,
        points,
        incomplete,
    })
}

fn visit_snapshot(
    source: &mut (impl Read + Seek),
    mut visit: impl for<'data, 'item> FnMut(Primitive<'data, 'item>) -> io::Result<()>,
) -> io::Result<SnapshotHeader> {
    source.seek(SeekFrom::Start(0))?;
    let mut reader = SnapshotReader::new(source);
    let Some(Block::Header(header)) = reader.next_block()? else {
        return Err(invalid("Нет начального заголовка OSM"));
    };
    while let Some(block) = reader.next_block()? {
        let Block::Data(data) = block else {
            return Err(invalid("Лишний заголовок в снимке OSM"));
        };
        decode_primitive_block(&data, &mut visit)?;
    }
    Ok(header)
}

fn text_tags<'a>(tags: &[Tag<'a>]) -> io::Result<Vec<(&'a str, &'a str)>> {
    let utf8 = |value| std::str::from_utf8(value).map_err(|_| invalid("Тег OSM не является UTF-8"));
    tags.iter()
        .map(|&(key, value)| Ok((utf8(key)?, utf8(value)?)))
        .collect()
}

fn own_tags(tags: &[(&str, &str)]) -> Vec<(String, String)> {
    tags.iter()
        .map(|&(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn membership(
    relation: Relation<'_, '_>,
    selection: Selection,
) -> io::Result<Option<AreaMembership>> {
    if !relation
        .tags
        .iter()
        .any(|&(key, value)| key == b"type" && matches!(value, b"multipolygon" | b"boundary"))
    {
        return Ok(None);
    }
    let tags = text_tags(relation.tags)?;
    let mut uses = selection.uses(&tags);
    uses.retain(|kind| kind.requires_closed_way());
    if uses.is_empty() {
        return Ok(None);
    }
    let mut result = AreaMembership {
        uses,
        outer: Vec::new(),
        inner: Vec::new(),
        unsupported: false,
        tags: own_tags(&tags),
    };
    for member in relation.members {
        let role = match member.role {
            b"" | b"outer" => &mut result.outer,
            b"inner" => &mut result.inner,
            _ => continue,
        };
        match member.kind {
            MemberKind::Way => role.push(member.id),
            MemberKind::Relation => result.unsupported = true,
            MemberKind::Node => {}
        }
    }
    Ok((!result.outer.is_empty() || result.unsupported).then_some(result))
}

fn ring_members<'a>(
    ways: &'a BTreeMap<i64, Vec<i64>>,
    ids: &[i64],
) -> Result<Vec<MemberWay<'a>>, String> {
    ids.iter()
        .map(|&id| {
            ways.get(&id)
                .map(|nodes| MemberWay {
                    id,
                    nodes: nodes.as_slice(),
                })
                .ok_or_else(|| format!("нет исходного пути {id}"))
        })
        .collect()
}

fn node_error(error: NodeError) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Некорректный индекс OSM: {error:?}"),
    )
}
