//! Optional facade overlay using the existing visual tile worker and PBR assets.

mod entrance;
pub(super) mod housing;
mod panels;
pub(super) mod porches;
pub(super) mod wall_finish;
mod window_finish;

use panels::WindowState;

use bevy::{
    asset::RenderAssetUsages,
    image::ImageSampler,
    mesh::PrimitiveTopology,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use oren_mapgen::{
    chunks::ChunkId,
    storage::{
        MapStorage,
        facades::{FacadeConfig, FacadeStorage},
    },
    streaming::Level,
    tile_data::Tile,
};
use std::{io, path::Path};

pub(crate) fn open_config(root: &Path, map: &MapStorage) -> io::Result<Option<FacadeStorage>> {
    let Some(bytes) = FacadeConfig::read_bytes(root, map)? else {
        return Ok(None);
    };
    let config: FacadeConfig = ron::de::from_bytes(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Конфигурация фасадов для {}: {error}", map.index_sha256()),
        )
    })?;
    let layer = config.open(root, map)?;
    tracing::info!(
        map_index_sha256 = map.index_sha256(),
        facade_index_sha256 = layer.index_sha256(),
        "Подключён проверенный слой фасадов"
    );
    Ok(Some(layer))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FacadeFinish {
    Window(WindowState),
    Entry,
}

pub(super) fn near_meshes(
    storage: Option<&FacadeStorage>,
    map: Option<&MapStorage>,
    id: ChunkId,
    level: Level,
    housing: Option<(&housing::Catalogue, &Tile, &[porches::Site])>,
) -> io::Result<Vec<(FacadeFinish, Mesh)>> {
    let Some(storage) = storage.filter(|_| level == Level::Near) else {
        return Ok(Vec::new());
    };
    let tile =
        storage
            .load_tile(id)?
            .unwrap_or_else(|| oren_mapgen::storage::facades::FacadeTile {
                id,
                records: Vec::new(),
            });
    let mut groups = panels::prepare(&tile)?;
    if let Some((catalogue, base, sites)) = housing {
        catalogue.append(base, &tile, &mut groups);
        porches::clear_openings(&mut groups, sites);
    }
    let mut meshes: Vec<_> = WindowState::ALL
        .into_iter()
        .zip(groups)
        .filter(|(_, group)| !group.positions.is_empty())
        .map(|(state, group)| (FacadeFinish::Window(state), panel_mesh(group)))
        .collect();
    if let Some(records) = map.and_then(|map| entrance::verified_records(map, storage, &tile)) {
        meshes.push((
            FacadeFinish::Entry,
            panel_mesh(panels::prepare_entry(id, &records)?),
        ));
    }
    Ok(meshes)
}

fn panel_mesh(group: panels::PanelMesh) -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, group.positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, group.normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, group.uv);
    mesh
}

pub(super) struct WindowMaterials {
    dark: Handle<StandardMaterial>,
    dusk: Handle<StandardMaterial>,
    entry: Handle<StandardMaterial>,
    pub(super) porch: Handle<StandardMaterial>,
    porch_surface: Handle<Image>,
    porch_weather: [u8; 2],
    emission_level: u8,
}

impl WindowMaterials {
    pub(super) fn create(world: &mut World) -> io::Result<Self> {
        if !world.contains_resource::<Assets<StandardMaterial>>() {
            return Err(io::Error::other("Нет хранилища материалов окон"));
        }
        let mut images = world
            .get_resource_mut::<Assets<Image>>()
            .ok_or_else(|| io::Error::other("Нет хранилища изображений окон"))?;
        let maps = window_finish::window_maps();
        let base = images.add(image(maps.base_color_srgba, TextureFormat::Rgba8UnormSrgb));
        let mask = images.add(image(maps.emissive_mask_rgba, TextureFormat::Rgba8Unorm));
        let roughness = images.add(image(maps.roughness_rgba, TextureFormat::Rgba8Unorm));
        let entry = images.add(image(entrance::finish(), TextureFormat::Rgba8UnormSrgb));
        let mut lens = Image::new(
            Extent3d {
                width: 2,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            vec![0, 0, 0, 255, 255, 255, 255, 255],
            TextureFormat::Rgba8Unorm,
            RenderAssetUsages::RENDER_WORLD,
        );
        lens.sampler = ImageSampler::nearest();
        let lens = images.add(lens);
        let mut palette = Image::new(
            Extent3d {
                width: 1,
                height: 3,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            porch_palette([0, 0]).to_vec(),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        palette.sampler = ImageSampler::nearest();
        let porch_surface = images.add(palette);
        let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
        let daylight = StandardMaterial {
            base_color_texture: Some(base),
            alpha_mode: AlphaMode::Opaque,
            metallic: 0.0,
            perceptual_roughness: 1.0,
            metallic_roughness_texture: Some(roughness),
            reflectance: 0.52,
            ..default()
        };
        let dusk = materials.add(StandardMaterial {
            emissive_texture: Some(mask),
            ..daylight.clone()
        });
        Ok(Self {
            dark: materials.add(daylight),
            dusk,
            porch: materials.add(StandardMaterial {
                emissive_texture: Some(lens),
                base_color_texture: Some(porch_surface.clone()),
                perceptual_roughness: 0.74,
                metallic: 0.12,
                ..default()
            }),
            entry: materials.add(StandardMaterial {
                base_color_texture: Some(entry),
                alpha_mode: AlphaMode::Opaque,
                metallic: 0.35,
                perceptual_roughness: 0.65,
                ..default()
            }),
            emission_level: 0,
            porch_weather: [0; 2],
            porch_surface,
        })
    }

    pub(super) fn material(&self, finish: FacadeFinish) -> Handle<StandardMaterial> {
        match finish {
            FacadeFinish::Window(WindowState::Dark) => self.dark.clone(),
            FacadeFinish::Window(WindowState::Dusk) => self.dusk.clone(),
            FacadeFinish::Entry => self.entry.clone(),
        }
    }

    pub(super) fn weather(
        &mut self,
        layers: oren_shared::ClimateSurfaces,
        images: &mut Assets<Image>,
    ) {
        let next =
            [layers.ground.snow, layers.paving.snow].map(|v| (v.clamp(0., 1.) * 48.).round() as u8);
        if next == self.porch_weather {
            return;
        }
        if let Some(mut image) = images.get_mut(&self.porch_surface)
            && let Some(data) = image.data.as_mut()
        {
            data.copy_from_slice(&porch_palette(next));
            self.porch_weather = next;
        }
    }

    pub(super) fn update(&mut self, elevation_degrees: f32, assets: &mut Assets<StandardMaterial>) {
        let new = dusk_level(elevation_degrees);
        if self.emission_level == new {
            return;
        }
        if let Some(mut material) = assets.get_mut(&self.porch) {
            let weight = f32::from(new) / 32.0;
            material.emissive = LinearRgba::rgb(5.2 * weight, 2.7 * weight, 0.93 * weight);
        }
        if let Some(mut material) = assets.get_mut(&self.dusk) {
            let weight = f32::from(new) / 32.0;
            material.emissive = LinearRgba::rgb(1.2 * weight, 0.66 * weight, 0.25 * weight);
            self.emission_level = new;
        }
    }
}

pub(super) fn dusk_level(elevation_degrees: f32) -> u8 {
    if !elevation_degrees.is_finite() {
        return 0;
    }
    let evening = ((2.0 - elevation_degrees) * 0.1).clamp(0.0, 1.0);
    (32.0 * evening * evening * (3.0 - 2.0 * evening)).round() as u8
}

fn image(data: Vec<u8>, format: TextureFormat) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: window_finish::SIZE,
            height: window_finish::SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

fn porch_palette([roof, step]: [u8; 2]) -> [u8; 12] {
    let mut pixels = [255; 12];
    for (offset, dry, coverage) in [
        (4, [52u8, 57, 62], roof as f32 / 48.),
        (8, [143, 139, 130], step as f32 / 96.),
    ] {
        for (i, snow) in [207u8, 214, 220].into_iter().enumerate() {
            let from = f32::from(dry[i]);
            pixels[offset + i] = (from + (f32::from(snow) - from) * coverage).round() as u8;
        }
    }
    pixels
}
