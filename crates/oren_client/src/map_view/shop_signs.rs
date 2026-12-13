//! An atlas shared by the city and one sign mesh per visible Near tile.

mod atlas;
mod walls;

use super::facades;
use bevy::prelude::*;
use oren_mapgen::{chunks::ChunkId, streaming::Level, tile_data::Tile};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SHOPS: usize = 50_000;
const MAX_STYLES: usize = 128;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileData {
    version: u16,
    source_sha256: String,
    shops: Vec<Shop>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shop {
    id: u64,
    x: f32,
    z: f32,
    name: String,
    background: [u8; 3],
    foreground: [u8; 3],
    symbol: String,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct Style {
    name: String,
    background: [u8; 3],
    foreground: [u8; 3],
    mark: Mark,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum Mark {
    Diamond,
    Peak,
    Orbit,
    Bars,
    Fork,
    Stack,
    Six,
    Cross,
}

impl Mark {
    fn parse(value: &str) -> io::Result<Self> {
        match value {
            "Diamond" => Ok(Self::Diamond),
            "Peak" => Ok(Self::Peak),
            "Orbit" => Ok(Self::Orbit),
            "Bars" => Ok(Self::Bars),
            "Fork" => Ok(Self::Fork),
            "Stack" => Ok(Self::Stack),
            "Six" => Ok(Self::Six),
            "Cross" => Ok(Self::Cross),
            _ => Err(io::Error::other("Неизвестный знак магазина")),
        }
    }
}

struct Site {
    local: Vec2,
    slot: usize,
}

#[derive(Default)]
pub(super) struct Catalogue {
    tiles: BTreeMap<ChunkId, Vec<Site>>,
    grid: atlas::Grid,
}

#[derive(Default)]
pub(super) struct Finish {
    pub material: Option<Handle<StandardMaterial>>,
    dusk: u8,
}

impl Finish {
    pub fn update(&mut self, elevation: f32, materials: &mut Assets<StandardMaterial>) {
        let next = facades::dusk_level(elevation);
        if next != self.dusk
            && let Some(handle) = self.material.as_ref()
            && let Some(mut material) = materials.get_mut(handle)
        {
            let gain = 1.25 * f32::from(next) / 32.0;
            material.emissive = LinearRgba::rgb(gain, gain, gain);
            self.dusk = next;
        }
    }
}

pub(super) fn load(world: &mut World, root: &Path, source: &str) -> (Catalogue, Finish) {
    let (catalogue, image) = match Catalogue::read(root, source) {
        Ok(pair) => pair,
        Err(error) => {
            tracing::warn!(%error, "Слой вывесок магазинов недоступен");
            return default();
        }
    };
    let Some(mut images) = world.get_resource_mut::<Assets<Image>>() else {
        return default();
    };
    let texture = images.add(image);
    let Some(mut materials) = world.get_resource_mut::<Assets<StandardMaterial>>() else {
        return default();
    };
    let material = materials.add(StandardMaterial {
        base_color_texture: Some(texture.clone()),
        emissive_texture: Some(texture),
        perceptual_roughness: 0.62,
        reflectance: 0.24,
        ..default()
    });
    tracing::info!(
        tiles = catalogue.tiles.len(),
        shops = catalogue.tiles.values().map(Vec::len).sum::<usize>(),
        "Загружен каталог вывесок"
    );
    (
        catalogue,
        Finish {
            material: Some(material),
            dusk: 0,
        },
    )
}

impl Catalogue {
    fn read(root: &Path, source: &str) -> io::Result<(Self, Image)> {
        let mut bytes = Vec::new();
        File::open(root.join("data/shop-signs.ron"))?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes, source)
    }

    fn parse(bytes: &[u8], source: &str) -> io::Result<(Self, Image)> {
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("Каталог вывесок слишком велик"));
        }
        let mut data: FileData = ron::de::from_bytes(bytes).map_err(io::Error::other)?;
        if data.version != 1
            || data.source_sha256 != source
            || data.shops.is_empty()
            || data.shops.len() > MAX_SHOPS
        {
            return Err(io::Error::other("Каталог вывесок не соответствует карте"));
        }
        let mut tiles = BTreeMap::<ChunkId, Vec<Site>>::new();
        let mut styles = BTreeMap::new();
        let mut previous = 0;
        data.shops.sort_unstable_by_key(|shop| shop.id);
        for shop in data.shops {
            if shop.id == previous
                || shop.name.trim().is_empty()
                || shop.name.chars().count() > 48
                || shop.name.chars().any(char::is_control)
                || shop.foreground == shop.background
            {
                return Err(io::Error::other("Некорректная запись магазина"));
            }
            previous = shop.id;
            let tile = super::camera_tile(Vec3::new(shop.x, 0., shop.z))
                .ok_or_else(|| io::Error::other("Неверные координаты магазина"))?;
            let style = Style {
                name: shop.name,
                foreground: shop.foreground,
                background: shop.background,
                mark: Mark::parse(&shop.symbol)?,
            };
            let next_slot = styles.len();
            let slot = *styles.entry(style).or_insert(next_slot);
            if slot >= MAX_STYLES {
                return Err(io::Error::other("Слишком много оформлений вывесок"));
            }
            let [x, z] = tile.origin_mm().map(|mm| (mm as f64 * 0.001) as f32);
            tiles.entry(tile).or_default().push(Site {
                local: Vec2::new(shop.x - x, shop.z - z),
                slot,
            });
        }
        let grid = atlas::Grid::new(styles.len());
        let image = grid.render(&styles)?;
        Ok((Self { tiles, grid }, image))
    }

    pub fn prepare(&self, tile: &Tile, level: Level) -> Option<Mesh> {
        if level != Level::Near {
            return None;
        }
        walls::mesh(tile, self.tiles.get(&tile.id)?, &self.grid)
    }
}
