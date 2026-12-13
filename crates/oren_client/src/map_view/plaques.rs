//! Street-facing original plaques for three pinned public building walls.
mod addresses;

use bevy::{
    asset::RenderAssetUsages,
    image::ImageSampler,
    mesh::PrimitiveTopology,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use oren_mapgen::{
    chunks::ChunkId,
    material::MapMaterial,
    storage::{MapStorage, facades::FacadeStorage},
    streaming::Level,
    tile_data::Tile,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};

// Installed publication. The later Union geometry has a different tile at House 9.
pub(super) const GEOM27: (&str, &str) = (
    crate::map_profiles::GEOM27,
    "ef2bb0775711b08f74dadf64d7eb7d39a0747cbe36f5357022e543aab2543158",
);

const THEATRE_TILE: ChunkId = ChunkId { x: 0, z: 3 };
const THEATRE_SHA: &str = "85a164dea7909ba082d69173fddd8b014aad431294e6bdc4a3dbdbd30ad38a7b";
const THEATRE_PNG: &str = "5b3011387eddad3372090a541e26ba636fa7f3bd587842e2693ad4d67ac82f13";
const HOUSE14_PNG: &str = "ef552774171aa83ab7a37954c41da23ccf39333abbd60e7b7adc68318948138d";
const HOUSE9_PNG: &str = "a52df7b8e887873cb5b83964d92d5feffba47ad3ad6f9c42686bf4896cc38a74";
const THEATRE_WALL: [[[i32; 3]; 3]; 2] = [
    [
        [181445, 25017, 216295],
        [181445, 32017, 216295],
        [160288, 32017, 159363],
    ],
    [
        [181445, 25017, 216295],
        [160288, 32017, 159363],
        [160288, 25017, 159363],
    ],
];
const THEATRE_FRONT: [[f64; 3]; 4] = [
    [169.710_950_426_515_95, 27.35, 952.791_265_616_743_1],
    [171.975_181_220_203_55, 27.35, 958.884_151_543_208_3],
    [171.975_181_220_203_55, 29.35, 958.884_151_543_208_3],
    [169.710_950_426_515_95, 29.35, 952.791_265_616_743_1],
];
const THEATRE_NORMAL: [f64; 3] = [-0.937_367_065_610_019_4, 0., 0.348_343_199_028_862_46];
const UV: [[f32; 2]; 4] = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
const WOUND_FACES: [[usize; 4]; 6] = [
    [0, 1, 2, 3],
    [4, 7, 6, 5],
    [0, 4, 5, 1],
    [1, 5, 6, 2],
    [2, 6, 7, 3],
    [3, 7, 4, 0],
];

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Kind {
    House14,
    House9,
    Theatre,
}

impl Kind {
    fn source(self) -> (&'static str, [u32; 2], &'static str) {
        match self {
            Self::House14 => ("dzerzhinskogo-14", [576, 256], HOUSE14_PNG),
            Self::House9 => ("dzerzhinskogo-9", [576, 256], HOUSE9_PNG),
            Self::Theatre => ("gorky-theatre", [1040, 320], THEATRE_PNG),
        }
    }

    pub(super) fn way(self) -> i64 {
        match self {
            Self::House14 => 44_555_940,
            Self::House9 => 44_555_810,
            Self::Theatre => 43_838_067,
        }
    }
}

#[derive(Default)]
pub(super) struct Materials(BTreeMap<Kind, Handle<StandardMaterial>>);

impl Materials {
    pub(super) fn load(world: &mut World, map: &MapStorage, layer: Option<&FacadeStorage>) -> Self {
        let mut result = BTreeMap::new();
        let Some(layer) = layer else {
            return Self(result);
        };
        if !addresses::accepts_indices(
            map.index_sha256(),
            layer.index_sha256(),
            &map.index().source.sha256,
        ) {
            return Self(result);
        }
        for kind in [Kind::House14, Kind::House9, Kind::Theatre] {
            if kind == Kind::Theatre && !theatre_profile(map) {
                continue;
            }
            match plaque_texture(kind) {
                Ok(image) => {
                    let texture = world.resource_mut::<Assets<Image>>().add(image);
                    let material =
                        world
                            .resource_mut::<Assets<StandardMaterial>>()
                            .add(StandardMaterial {
                                base_color_texture: Some(texture),
                                metallic: 0.0,
                                perceptual_roughness: 0.64,
                                reflectance: 0.31,
                                ..default()
                            });
                    result.insert(kind, material);
                }
                Err(error) => {
                    tracing::warn!(?kind, %error, "Текстура адресной таблички недоступна")
                }
            }
        }
        Self(result)
    }

    pub(super) fn get(&self, kind: Kind) -> Option<Handle<StandardMaterial>> {
        self.0.get(&kind).cloned()
    }
}

fn plaque_texture(kind: Kind) -> io::Result<Image> {
    load_texture(Path::new("assets/map-plaques"), kind)
}

fn load_texture(base: &Path, kind: Kind) -> io::Result<Image> {
    let (name, [width, height], sha) = kind.source();
    let path = base.join(format!("{name}.png"));
    let length = std::fs::metadata(&path)?.len();
    if length == 0 || length > 1_048_576 {
        return Err(io::Error::other("Недопустимый размер текстуры таблички"));
    }
    let bytes = std::fs::read(path)?;
    if format!("{:x}", Sha256::digest(&bytes)) != sha
        || bytes.get(..16) != Some(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice())
        || bytes.get(16..20) != Some(width.to_be_bytes().as_slice())
        || bytes.get(20..24) != Some(height.to_be_bytes().as_slice())
    {
        return Err(io::Error::other("Изменилась текстура таблички"));
    }
    let rgba = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .map_err(io::Error::other)?
        .into_rgba8();
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba.into_raw(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    Ok(image)
}

fn theatre_profile(map: &MapStorage) -> bool {
    addresses::theatre_index(map.index_sha256())
        && map.index().tiles.iter().any(|tile| {
            tile.id() == THEATRE_TILE && tile.sha256 == THEATRE_SHA && tile.bytes == 327_994
        })
}

pub(super) fn prepare(
    map: &MapStorage,
    layer: Option<&FacadeStorage>,
    tile: &Tile,
    level: Level,
    origin: Vec3,
) -> io::Result<Option<(Kind, Mesh)>> {
    let Some(layer) = layer.filter(|_| level == Level::Near) else {
        return Ok(None);
    };
    if !addresses::accepts_indices(
        map.index_sha256(),
        layer.index_sha256(),
        &map.index().source.sha256,
    ) {
        return Ok(None);
    }
    if map.index_sha256() == GEOM27.0 {
        let expected = match tile.id {
            THEATRE_TILE => (
                17_686,
                "06c9579ef0a61ab1b41a4c1fb174f95dfb0a6a5935a04dadaf26ab673b5944bd",
            ),
            ChunkId { x: 5, z: -26 } => (
                177_214,
                "bd4e98ab7d25b00d9c12791136f0bebd922f1f51799d8eb34c33fd18ad19dd31",
            ),
            ChunkId { x: 5, z: -27 } => (
                140_506,
                "b7c53795146e927e93def5abf83d24c5137b55337612ffa453aae4a56177b052",
            ),
            _ => return Ok(None),
        };
        if !layer
            .tiles()
            .iter()
            .any(|entry| entry.id() == tile.id && (entry.bytes, entry.sha256.as_str()) == expected)
            || layer.load_tile(tile.id)?.is_none()
        {
            return Err(io::Error::other("Не подтверждён фасад владельца таблички"));
        }
    }
    if tile.id == THEATRE_TILE && theatre_profile(map) {
        if !THEATRE_WALL.iter().all(|triangle| {
            tile.collision.contains(triangle)
                && tile.lods.iter().all(|lod| {
                    lod.iter().any(|face| {
                        face.material == MapMaterial::BuildingWall as u16
                            && face.triangle == *triangle
                    })
                })
        }) {
            return Err(io::Error::other("Табличка театра потеряла точную стену"));
        }
        return Ok(Some((
            Kind::Theatre,
            mesh(THEATRE_FRONT, THEATRE_NORMAL, 0.028, origin),
        )));
    }
    let Some(plaque) = addresses::for_near_tile(map, layer, tile)? else {
        return Ok(None);
    };
    let kind = match (plaque.way, plaque.street, plaque.number) {
        (44_555_940, "проспект Дзержинского", "14") => Kind::House14,
        (44_555_810, "проспект Дзержинского", "9") => Kind::House9,
        _ => return Err(io::Error::other("Владелец адресной таблички изменился")),
    };
    Ok(Some((
        kind,
        mesh(plaque.world_corners, plaque.outward, 0.011, origin),
    )))
}

fn mesh(front: [[f64; 3]; 4], outward: [f64; 3], depth: f64, origin: Vec3) -> Mesh {
    let local = |xyz: [f64; 3]| {
        let [x, y, z] = origin.to_array().map(f64::from);
        Vec3::from_array([
            (xyz[0] - x) as f32,
            (xyz[1] - y) as f32,
            (xyz[2] - z) as f32,
        ])
    };
    let points: [Vec3; 8] = std::array::from_fn(|index| {
        let corner = front[index % 4];
        if index < 4 {
            local(corner)
        } else {
            local(std::array::from_fn(|axis| {
                corner[axis] - depth * outward[axis]
            }))
        }
    });
    let mut positions = Vec::with_capacity(36);
    let mut normals = Vec::with_capacity(36);
    let mut uv = Vec::with_capacity(36);
    for (index, corners) in WOUND_FACES.into_iter().enumerate() {
        let [a, b, c, d] = corners.map(|corner| points[corner]);
        let normal = (b - a).cross(c - a).normalize_or_zero().to_array();
        for vertex in [0, 1, 2, 0, 2, 3] {
            positions.push([a, b, c, d][vertex].to_array());
            normals.push(normal);
            uv.push(if index == 0 { UV[vertex] } else { [0., 0.] });
        }
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    mesh
}
