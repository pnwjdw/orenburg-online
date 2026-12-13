//! Close the verified paving gap at the terminus of two original through ways.

use super::{
    ALL_LEVELS, Generator, NEAR_LEVELS, Section, densify, junction::CURB_MM, lerp, vertex,
};
use crate::{
    extract::{CityExtract, TaggedWay},
    material::MapMaterial,
    road::ribbon,
    tile_builder::Tiles,
    tile_mesh::WorldVertex,
    ways::WayUse,
};
use std::io;

const SOURCE_EPOCH: i64 = 1_795_555_283;
const SHARED_NODE: i64 = 1_369_884_294;
const THROUGH_WAYS: [i64; 2] = [291_372_099, 291_372_100];
const ALLEY: i64 = 125_721_935;
const INCOMING_REFS: [i64; 2] = [795_711_076, SHARED_NODE];
const OUTGOING_REFS: [i64; 5] = [
    SHARED_NODE,
    2_489_134_807,
    2_489_134_809,
    1_136_156_052,
    556_368_845,
];
const ALLEY_REFS: [i64; 6] = [
    1_395_752_455,
    1_395_752_445,
    3_412_504_308,
    1_395_752_444,
    1_588_940_339,
    SHARED_NODE,
];
const THROUGH_TAGS: [(&str, &str); 7] = [
    ("est_width", "15"),
    ("highway", "primary"),
    ("lanes", "4"),
    ("maxspeed", "RU:urban"),
    ("name", "улица 8 Марта"),
    ("name:etymology:wikidata", "Q38964"),
    ("surface", "asphalt"),
];
const ALLEY_TAGS: [(&str, &str); 3] = [
    ("highway", "service"),
    ("service", "alley"),
    ("surface", "asphalt"),
];
const CARRIAGEWAY_M: f64 = 14.0;
const WALKWAY_M: f64 = 2.0;

#[derive(Clone, Copy)]
struct Cap {
    center: WorldVertex,
    road: WorldVertex,
    opposite_road: WorldVertex,
    curb: WorldVertex,
    sidewalk: WorldVertex,
}

impl Cap {
    fn from_section(section: Section) -> io::Result<Self> {
        let curb_y = section.base + f64::from(CURB_MM) / 1_000.0;
        Ok(Self {
            center: vertex(lerp(section.left, section.right, 0.5), section.base)?,
            road: vertex(section.left, section.base)?,
            opposite_road: vertex(section.right, section.base)?,
            curb: vertex(section.left, curb_y)?,
            sidewalk: vertex(
                lerp(section.left, section.right, -WALKWAY_M / CARRIAGEWAY_M),
                curb_y,
            )?,
        })
    }
}

impl Generator<'_> {
    pub(super) fn close_verified_paving_gap(&mut self, city: &CityExtract) -> io::Result<()> {
        let Some([incoming, outgoing]) = verified_sources(city) else {
            return Ok(());
        };
        let mut caps = Vec::with_capacity(2);
        for (arm, take_last) in [(incoming, true), (outgoing, false)] {
            let positions = &arm.geometry.positions;
            // Changing a way at the island clip or a tunnel/bridge would
            // change the attribution of its end cap. These source arms must survive whole.
            let Some(whole) = self.shore.clip_to_island(positions) else {
                return Ok(());
            };
            if whole.len() != 1 || whole[0] != *positions {
                return Ok(());
            }
            let Some(strip) = ribbon(&densify(positions), CARRIAGEWAY_M) else {
                return Ok(());
            };
            let profile = self.linear_profile(&strip, false)?;
            let cap = if take_last {
                profile.0.last()
            } else {
                profile.0.first()
            };
            let Some(&cap) = cap else {
                return Ok(());
            };
            caps.push(Cap::from_section(cap)?);
        }
        if let [incoming, outgoing] = caps.as_slice() {
            add_patch(&mut self.tiles, *incoming, *outgoing)?;
        }
        Ok(())
    }
}

fn verified_sources(city: &CityExtract) -> Option<[&TaggedWay; 2]> {
    if city.header.timestamp != Some(SOURCE_EPOCH) {
        return None;
    }
    let [a, b] = THROUGH_WAYS;
    let incoming = city.ways.get(&a)?;
    let outgoing = city.ways.get(&b)?;
    let alley = city.ways.get(&ALLEY)?;
    if !exact_way(incoming, &INCOMING_REFS, &THROUGH_TAGS)
        || !exact_way(outgoing, &OUTGOING_REFS, &THROUGH_TAGS)
        || !exact_way(alley, &ALLEY_REFS, &ALLEY_TAGS)
        || city.ways.iter().any(|(&id, way)| {
            id != ALLEY
                && !THROUGH_WAYS.contains(&id)
                && way.geometry.source_nodes.contains(&SHARED_NODE)
        })
    {
        return None;
    }
    Some([incoming, outgoing])
}

fn exact_way(way: &TaggedWay, refs: &[i64], tags: &[(&str, &str)]) -> bool {
    way.geometry.uses == [WayUse::Road]
        && way.geometry.source_nodes == refs
        && way.geometry.positions.len() == refs.len()
        && way.tags.len() == tags.len()
        && tags
            .iter()
            .all(|&(key, value)| way.tags.iter().any(|(k, v)| k == key && v == value))
}

fn add_patch(tiles: &mut Tiles, incoming: Cap, outgoing: Cap) -> io::Result<()> {
    let xz = |[x, _, z]: WorldVertex| [x, z];
    // Both source caps keep their exact, independently sampled grades and
    // widths. The patch is the east-side complement of these two caps.
    if incoming.center != outgoing.center
        || xz(incoming.center) != [233_116, 74_363]
        || xz(incoming.road) != [239_568, 71_649]
        || xz(outgoing.road) != [239_671, 71_907]
        || xz(incoming.opposite_road) != [226_663, 77_077]
        || xz(outgoing.opposite_road) != [226_561, 76_818]
        || xz(incoming.sidewalk) != [241_412, 70_873]
        || xz(outgoing.sidewalk) != [241_544, 71_206]
        || incoming.curb[1] != outgoing.curb[1]
    {
        return Ok(());
    }
    // The original node rounds onto one cap's paved side. This is the
    // nearest integer grid point to the cap intersection within the gap,
    // 6.1 mm from the crossing of the two rounded cap lines.
    let apex = [233_128, incoming.center[1], 74_358];
    let road = upward([apex, incoming.road, outgoing.road]);
    tiles.triangle(road, MapMaterial::Road as u16, ALL_LEVELS, true)?;
    for face in [
        [incoming.curb, incoming.sidewalk, outgoing.sidewalk],
        [incoming.curb, outgoing.sidewalk, outgoing.curb],
    ] {
        tiles.triangle(
            upward(face),
            MapMaterial::Sidewalk as u16,
            NEAR_LEVELS,
            true,
        )?;
    }
    Ok(())
}

fn upward(mut face: [WorldVertex; 3]) -> [WorldVertex; 3] {
    let [a, b, c] = face.map(|point| point.map(i64::from));
    let normal_y = (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2]);
    if normal_y < 0 {
        face.swap(1, 2);
    }
    face
}
