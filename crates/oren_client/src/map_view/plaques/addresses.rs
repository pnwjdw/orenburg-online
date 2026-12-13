//! Exact source addresses for two backed street-facing plaques. Placements are original designs.

use crate::map_profiles::{GEOM15, GEOM17, GEOM18, GEOM19, GEOM22};
use oren_mapgen::{
    chunks::ChunkId,
    material::MapMaterial,
    storage::{MapStorage, facades::FacadeStorage},
    tile_data::Tile,
};
use std::{collections::BTreeSet, io};

const OSM: &str = "63d59aae20bd91f4cf321a5597549ba8f01d5c331ff8f03b41eb77867699e0df";
const HOUSE_ONLY: (&str, &str) = (
    "0e9387418fba470b827e5d35bd704ec6dfa80a8882f460b0d0fa6f3b1a767cdb",
    "32bb9bd5488d4f84a1e0e910bd63aa1319c748e0eb4157e7da2027573a878e90",
);
const WITH_THEATRE: &[(&str, &str)] = &[
    (
        "4a9facf7a7e674b9b3ce21014f64a93eb3e7eb8ac372913319e4d2cd5b8d4e66",
        "3fbfbb7a82e1f6dc10acda629166f570aa91b776846111ff1e4819354b363d93",
    ),
    (
        GEOM15,
        "742b6848f44ab6b79ffb22a1cddde5226d9b3ea589cd63c62a526900087a1e0f",
    ),
    (
        "0ca007c741dd5fb8c9bdfa61692eba9518dfe93df1fd0d54c62cb1bf2e28708f",
        "a02e73210b52de07ac41093f8028e74230a1d206cb75cf0816a791e4f01def92",
    ),
    (
        GEOM17,
        "173d264b0e26dedd70521b72e9053ac37104015745bd39f45414ff74e172172e",
    ),
    (
        GEOM18,
        "8d84cd9c6908cb039d4c8bde1cf2f22be077bdd2f4a41fb5cea8324fe2f06351",
    ),
    (
        GEOM19,
        "7efb05d46cc7a0cf227f02dda1d8d3c7ee37126eac90ba23eb758696f20e632c",
    ),
    (
        GEOM22,
        "0885ac59d14fd5453f41f38446395563612917094f82cc4e1e7265b888713e71",
    ),
    super::GEOM27,
];
const STREET: &str = "проспект Дзержинского";
const WIDTH: f64 = 0.9;
const HEIGHT: f64 = 0.4;
const EDGE_STATION: f64 = 0.875;
const STANDOFF: f64 = 0.008;
const MAX_BACKING_ERROR: f64 = 0.002;

#[derive(Clone, Copy)]
struct Source {
    way: i64,
    number: &'static str,
    tile: ChunkId,
    tile_sha: &'static str,
    wall: [[i32; 2]; 2],
    wall_y_mm: [i32; 2],
    reference_camera_xz: [f64; 2],
    near_first_end: bool,
    centre_y_m: f64,
}

const SITES: [Source; 2] = [
    Source {
        way: 44_555_940,
        number: "14",
        tile: ChunkId { x: 5, z: -27 },
        tile_sha: "34f26745d904879443ec379989722e922baa1231ff71b7300fe2523f4bb526e1",
        wall: [[1_533_485, -6_753_887], [1_583_047, -6_808_311]],
        wall_y_mm: [25_173, 41_173],
        reference_camera_xz: [1553.391, -6743.515],
        near_first_end: true,
        centre_y_m: 27.512,
    },
    Source {
        way: 44_555_810,
        number: "9",
        tile: ChunkId { x: 5, z: -26 },
        tile_sha: "906859c519421371b6b9c80ed3c05260ea10fb608e0c04e6e388b52b65190ad7",
        wall: [[1_407_169, -6_422_461], [1_428_939, -6_404_409]],
        wall_y_mm: [25_219, 41_219],
        reference_camera_xz: [1427.230, -6382.448],
        near_first_end: false,
        centre_y_m: 28.050,
    },
];

/// Physical geometry and typography inputs, in metres and outward-view reading order.
pub(super) struct Plaque {
    pub(super) way: i64,
    pub(super) street: &'static str,
    pub(super) number: &'static str,
    /// Lower-left, lower-right, upper-right and upper-left. The external face uses these UVs.
    pub(super) world_corners: [[f64; 3]; 4],
    pub(super) outward: [f64; 3],
}

type Point = [f64; 3];

fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn dot(a: Point, b: Point) -> f64 {
    a.into_iter().zip(b).map(|(left, right)| left * right).sum()
}

fn triangle_backs(point: Point, [a, b, c]: [Point; 3]) -> bool {
    let u = minus(b, a);
    let v = minus(c, a);
    let r = minus(point, a);
    let uu = dot(u, u);
    let uv = dot(u, v);
    let vv = dot(v, v);
    let det = uu * vv - uv * uv;
    if det <= 0.0 {
        return false;
    }
    let ru = dot(r, u);
    let rv = dot(r, v);
    let first = (ru * vv - rv * uv) / det;
    let second = (rv * uu - ru * uv) / det;
    let rest = std::array::from_fn(|axis| r[axis] - first * u[axis] - second * v[axis]);
    first >= -1e-5
        && second >= -1e-5
        && first + second <= 1.00001
        && dot(rest, rest) <= MAX_BACKING_ERROR * MAX_BACKING_ERROR
}

pub(super) fn accepts_indices(map: &str, facade: &str, source: &str) -> bool {
    source == OSM && ((map, facade) == HOUSE_ONLY || WITH_THEATRE.contains(&(map, facade)))
}

pub(super) fn theatre_index(map: &str) -> bool {
    WITH_THEATRE.iter().any(|&(index, _)| index == map)
}

fn mount(source: Source, tile: &Tile) -> io::Result<Plaque> {
    let [a, b] = source
        .wall
        .map(|point| point.map(|millimetres| f64::from(millimetres) * 0.001));
    let [dx, dz] = [b[0] - a[0], b[1] - a[1]];
    let length = dx.hypot(dz);
    let [tx, tz] = [dx / length, dz / length];
    let [cx, cz] = source.reference_camera_xz;
    let signs = ((cx - a[0]) * -tz + (cz - a[1]) * tx).signum();
    let outward = [-tz * signs, 0.0, tx * signs];
    let right = [tx * signs, 0.0, tz * signs];
    let station = if source.near_first_end {
        EDGE_STATION
    } else {
        length - EDGE_STATION
    };
    let centre = [a[0] + station * tx, source.centre_y_m, a[1] + station * tz];
    let backing_corners = [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]].map(|[x, y]| {
        [
            centre[0] + x * WIDTH * right[0],
            centre[1] + y * HEIGHT,
            centre[2] + x * WIDTH * right[2],
        ]
    });
    let min_y = f64::from(source.wall_y_mm[0]) * 0.001;
    let max_y = f64::from(source.wall_y_mm[1]) * 0.001;
    let [ox, oz] = source.tile.origin_mm().map(|x| x as f64 * 0.001);
    let physical: BTreeSet<_> = tile.collision.iter().copied().collect();
    let parts = tile.lods[0]
        .iter()
        .filter(|face| {
            face.material == MapMaterial::BuildingWall as u16 && physical.contains(&face.triangle)
        })
        .map(|face| {
            face.triangle.map(|[x, y, z]| {
                [
                    ox + f64::from(x) * 0.001,
                    f64::from(y) * 0.001,
                    oz + f64::from(z) * 0.001,
                ]
            })
        })
        .collect::<Vec<_>>();
    if tile.id != source.tile
        || backing_corners
            .iter()
            .chain(std::iter::once(&centre))
            .any(|&point| {
                point[1] < min_y
                    || point[1] > max_y
                    || !(ox..ox + 256.0).contains(&point[0])
                    || !(oz..oz + 256.0).contains(&point[2])
                    || !parts
                        .iter()
                        .any(|&triangle| triangle_backs(point, triangle))
            })
    {
        return Err(io::Error::other(
            "Адресная табличка не имеет точной стены и коллизии",
        ));
    }
    let world_corners = backing_corners
        .map(|point| std::array::from_fn(|axis| point[axis] + outward[axis] * STANDOFF));
    Ok(Plaque {
        way: source.way,
        street: STREET,
        number: source.number,
        world_corners,
        outward,
    })
}

pub(super) fn for_near_tile(
    map: &MapStorage,
    facades: &FacadeStorage,
    tile: &Tile,
) -> io::Result<Option<Plaque>> {
    if !accepts_indices(
        map.index_sha256(),
        facades.index_sha256(),
        &map.index().source.sha256,
    ) {
        return Ok(None);
    }
    let Some(&source) = SITES.iter().find(|site| site.tile == tile.id) else {
        return Ok(None);
    };
    if !map
        .index()
        .tiles
        .iter()
        .any(|row| row.id() == source.tile && row.sha256 == source.tile_sha)
    {
        return Err(io::Error::other("Изменилась геометрия адресной таблички"));
    }
    mount(source, tile).map(Some)
}
