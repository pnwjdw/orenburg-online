//! Paint admitted dry ground with a shared, metric OSM cover field.

use super::{finish::Finish, surface_material};
use crate::surface_textures::hash;
use bevy::{
    asset::RenderAssetUsages,
    image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    mesh::{Indices, VertexAttributeValues},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use oren_mapgen::{
    chunks::ChunkId,
    generate::ground_cover::{MASK_EDGE, Mask, SAMPLE_METRES},
    material::MapMaterial,
    storage::ground_cover::GroundCoverStorage,
};
use std::{collections::BTreeMap, io, sync::LazyLock};

const SHADES: usize = 8;
const WEATHER_TILES_PER_UPDATE: usize = 8;

pub(super) struct Prepared {
    pub(super) parts: Vec<(MapMaterial, Mesh)>,
    pub(super) mask: Mask,
}

pub(super) fn prepare(
    layer: &GroundCoverStorage,
    id: ChunkId,
    source: &mut Vec<(MapMaterial, Mesh)>,
) -> io::Result<Option<Prepared>> {
    let parts = partition(source)?;
    if parts.is_empty() {
        return Ok(None);
    }
    let mask = layer.load_tile(id)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Нет закреплённой маски сухого грунта",
        )
    })?;
    Ok(Some(Prepared { parts, mask }))
}

fn partition(source: &mut Vec<(MapMaterial, Mesh)>) -> io::Result<Vec<(MapMaterial, Mesh)>> {
    let mut painted = Vec::new();
    for (kind, mut mesh) in std::mem::take(source) {
        if !matches!(kind, MapMaterial::Terrain | MapMaterial::Green) {
            source.push((kind, mesh));
            continue;
        }
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Нет вершин грунта",
            ));
        };
        let Some(Indices::U32(indices)) = mesh.indices() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Нет индексов грунта",
            ));
        };
        let (triangles, remainder) = indices.as_chunks::<3>();
        if !remainder.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Некорректный индекс грунта",
            ));
        }
        let mut dry = Vec::new();
        let mut wet = Vec::new();
        for triangle in triangles {
            let mut above_water = true;
            for &index in triangle {
                let position = positions.get(index as usize).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Индекс вершины грунта вне меша")
                })?;
                above_water &= position[1] > 0.0;
            }
            let part = if above_water { &mut dry } else { &mut wet };
            part.extend_from_slice(triangle);
        }
        if dry.is_empty() {
            source.push((kind, mesh));
            continue;
        }
        let uv: Vec<_> = positions.iter().copied().map(mask_uv).collect();
        if !wet.is_empty() {
            let mut original = mesh.clone();
            original.insert_indices(Indices::U32(wet));
            source.push((kind, original));
        }
        mesh.insert_indices(Indices::U32(dry));
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
        painted.push((kind, mesh));
    }
    Ok(painted)
}

fn mask_uv([x, _, z]: [f32; 3]) -> [f32; 2] {
    [x, z].map(|axis| (axis / SAMPLE_METRES as f32 + 1.0) / MASK_EDGE as f32)
}

struct Palette(Box<[[u8; 4]]>);

impl Palette {
    fn for_texture(finish: Finish) -> Self {
        Self::new(if finish.liquid_only() {
            Finish::default()
        } else {
            finish
        })
    }

    fn new(finish: Finish) -> Self {
        let soil = surface_material(MapMaterial::Terrain)
            .base_color
            .to_linear();
        let grass = surface_material(MapMaterial::Green).base_color.to_linear();
        let mut colors = Vec::with_capacity(256 * SHADES);
        for weight in 0..=255 {
            let mix = weight as f32 / 255.0;
            let blend = |a, b| a + (b - a) * mix;
            let base = LinearRgba::rgb(
                blend(soil.red, grass.red),
                blend(soil.green, grass.green),
                blend(soil.blue, grass.blue),
            );
            for variation in 0..SHADES {
                let shade = 1.0 - variation as f32 * (0.09 + mix * 0.09) / (SHADES - 1) as f32;
                let color = Srgba::from(finish.tinted_ground(base, shade));
                let encode = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
                colors.push([
                    encode(color.red),
                    encode(color.green),
                    encode(color.blue),
                    255,
                ]);
            }
        }
        Self(colors.into_boxed_slice())
    }

    fn bake(&self, mask: &Mask) -> Vec<u8> {
        let shade = GROUND_SHADE.iter().copied();
        let mut rgba = Vec::with_capacity(MASK_EDGE * MASK_EDGE * 4);
        match mask {
            Mask::Uniform(value) => {
                let colors = &self.0[usize::from(*value) * SHADES..][..SHADES];
                rgba.extend(shade.flat_map(|index| colors[usize::from(index)]));
            }
            Mask::Mixed(values) => {
                rgba.extend(shade.zip(values.iter()).flat_map(|(index, &value)| {
                    self.0[usize::from(value) * SHADES + usize::from(index)]
                }));
            }
        }
        rgba
    }
}

static GROUND_SHADE: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let period = (MASK_EDGE - 2) as i64;
    let texel = |p: usize| (p as i64 - 1).rem_euclid(period);
    (0..MASK_EDGE * MASK_EDGE)
        .map(|i| {
            let x = texel(i % MASK_EDGE);
            let z = texel(i / MASK_EDGE);
            let variation = 0.7 * hash(x / 4, z / 4, 283) + 0.3 * hash(x, z, 811);
            (variation * (SHADES - 1) as f32).round() as u8
        })
        .collect()
});

struct Texture {
    mask: Mask,
    image: Handle<Image>,
    material: Handle<StandardMaterial>,
}

impl Texture {
    fn multiplier(finish: Finish) -> Color {
        if finish.liquid_only() && finish != Finish::default() {
            Color::from(finish.tinted_ground(LinearRgba::WHITE, 1.))
        } else {
            Color::WHITE
        }
    }

    fn new(
        mask: Mask,
        finish: Finish,
        palette: &Palette,
        images: &mut Assets<Image>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Self {
        let mut image = Image::new(
            Extent3d {
                width: MASK_EDGE as u32,
                height: MASK_EDGE as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            palette.bake(&mask),
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        );
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::ClampToEdge,
            address_mode_v: ImageAddressMode::ClampToEdge,
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            ..default()
        });
        let image = images.add(image);
        let mut surface = finish.material(MapMaterial::Terrain);
        surface.base_color = Self::multiplier(finish);
        surface.base_color_texture = Some(image.clone());
        let material = materials.add(surface);
        Self {
            mask,
            image,
            material,
        }
    }

    fn recolor(
        &self,
        bytes: Vec<u8>,
        finish: Finish,
        images: &mut Assets<Image>,
        materials: &mut Assets<StandardMaterial>,
    ) {
        if let Some(mut image) = images.get_mut(&self.image) {
            image.data = Some(bytes);
        }
        self.update_material(finish, materials);
    }

    fn update_material(&self, finish: Finish, materials: &mut Assets<StandardMaterial>) {
        if let Some(mut material) = materials.get_mut(&self.material) {
            let ground = finish.material(MapMaterial::Terrain);
            material.base_color = Self::multiplier(finish);
            material.perceptual_roughness = ground.perceptual_roughness;
            material.reflectance = ground.reflectance;
        }
    }
}

struct PendingWeather {
    finish: Finish,
    palette: Palette,
    mixed: BTreeMap<ChunkId, Vec<u8>>,
}

#[derive(Default)]
pub(super) struct Materials {
    finish: Finish,
    palette: Option<Palette>,
    uniform: [Option<Texture>; 2],
    mixed: BTreeMap<ChunkId, Texture>,
    pending: Option<PendingWeather>,
}

impl Materials {
    pub(super) fn bind(
        &mut self,
        id: ChunkId,
        mask: Mask,
        images: &mut Assets<Image>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Handle<StandardMaterial> {
        let finish = self.finish;
        let palette = self
            .palette
            .get_or_insert_with(|| Palette::for_texture(finish));
        let uniform = match &mask {
            Mask::Uniform(value) => Some(usize::from(*value != 0)),
            Mask::Mixed(_) => None,
        };
        let create = || Texture::new(mask, finish, palette, images, materials);
        if let Some(index) = uniform {
            self.uniform[index]
                .get_or_insert_with(create)
                .material
                .clone()
        } else {
            self.mixed.entry(id).or_insert_with(create).material.clone()
        }
    }

    pub(super) fn remove(
        &mut self,
        id: ChunkId,
        images: Option<&mut Assets<Image>>,
        materials: &mut Assets<StandardMaterial>,
    ) {
        if let Some(texture) = self.mixed.remove(&id) {
            materials.remove(texture.material.id());
            if let Some(images) = images {
                images.remove(texture.image.id());
            }
        }
        if let Some(pending) = &mut self.pending {
            pending.mixed.remove(&id);
        }
    }

    pub(super) fn update(
        &mut self,
        finish: Finish,
        images: &mut Assets<Image>,
        materials: &mut Assets<StandardMaterial>,
    ) {
        if self.finish == finish {
            self.pending = None;
            return;
        }
        if self.mixed.is_empty() && self.uniform.iter().all(Option::is_none) {
            self.finish = finish;
            self.palette = None;
            self.pending = None;
            return;
        }

        if finish.liquid_only() && self.finish.liquid_only() {
            self.pending = None;
            for texture in self.mixed.values().chain(self.uniform.iter().flatten()) {
                texture.update_material(finish, materials);
            }
            self.finish = finish;
            return;
        }

        let pending = self.pending.get_or_insert_with(|| PendingWeather {
            finish,
            palette: Palette::for_texture(finish),
            mixed: BTreeMap::new(),
        });
        let mut budget = WEATHER_TILES_PER_UPDATE;
        for (id, texture) in &self.mixed {
            if let std::collections::btree_map::Entry::Vacant(entry) = pending.mixed.entry(*id) {
                if budget == 0 {
                    return;
                }
                entry.insert(pending.palette.bake(&texture.mask));
                budget -= 1;
            }
        }

        // Update every active texture in one extraction tick. Neighbours keep
        // the prior shared weather tint until all new albedo bytes are ready.
        if let Some(pending) = self.pending.take() {
            for (id, bytes) in pending.mixed {
                self.mixed[&id].recolor(bytes, pending.finish, images, materials);
            }
            for texture in self.uniform.iter().flatten() {
                let bytes = pending.palette.bake(&texture.mask);
                texture.recolor(bytes, pending.finish, images, materials);
            }
            self.palette = Some(pending.palette);
            self.finish = pending.finish;
        }
    }
}
