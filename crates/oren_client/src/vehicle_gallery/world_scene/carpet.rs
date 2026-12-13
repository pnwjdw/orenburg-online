//! Filter only the verified original Lexus carpet when it is minified.

use super::{Result, manifest::Model};
use crate::surface_textures::opaque_srgb_mips;
use bevy::{
    gltf::GltfMaterialName,
    image::{ImageFilterMode, ImageSampler},
    prelude::*,
    render::render_resource::{TextureDimension, TextureFormat},
};
use sha2::{Digest, Sha256};
use std::path::Path;

const STOCK_SHA: &str = "b0a05fd974ecb5e92803193bdae1b04f62123df1930977e0de15e4de41e4087b";
const STOCK_PATH: &str =
    "vehicles/lexuslx/lexuslx-b0a05fd974ecb5e92803193bdae1b04f62123df1930977e0de15e4de41e4087b.glb";
const MATERIAL: &str = "MI_interior_3";
const BASE_SHA: &str = "a7d80d4051783b399ef2e6540faafe6423aece047aa7f2d4f1ee0293d5616957";
const SIZE: usize = 256;
const LEVELS: u32 = SIZE.ilog2() + 1;
const INDICES: usize = 424 * 3;

#[derive(Default, Resource)]
pub(super) struct Variants(Option<Binding>);

#[derive(Clone)]
struct Binding {
    original: Handle<StandardMaterial>,
    filtered: Handle<StandardMaterial>,
}

pub(super) fn bind(world: &mut World, root: Entity, model: &Model) -> Result {
    if model.sha256 != STOCK_SHA {
        return Ok(());
    }
    if model.path != STOCK_PATH {
        return Err("Путь исходного Lexus изменился".into());
    }
    let (part, original) = material(world, root)?;
    let original_material = world
        .resource::<Assets<StandardMaterial>>()
        .get(&original)
        .ok_or("Исходный материал ковролина не загружен")?;
    let source_texture = original_material
        .base_color_texture
        .as_ref()
        .ok_or("Нет карты цвета ковролина")?;
    let path = world
        .resource::<AssetServer>()
        .get_path(source_texture.id())
        .ok_or("Нет пути исходного ковролина")?;
    if path.path() != Path::new(STOCK_PATH)
        || path.label() != Some("Texture4")
        || original_material.alpha_mode != AlphaMode::Opaque
        || original_material.unlit
        || original_material.normal_map_texture.is_some()
        || original_material.metallic_roughness_texture.is_some()
        || original_material.occlusion_texture.is_some()
    {
        return Err("Изменилась привязка непрозрачного ковролина Lexus".into());
    }
    let source_image = world
        .resource::<Assets<Image>>()
        .get(source_texture)
        .ok_or("Не загружены исходные пиксели ковролина")?;
    let base = image_base(source_image)?;
    let cached = world
        .resource::<Variants>()
        .0
        .as_ref()
        .filter(|binding| binding.original == original)
        .cloned();
    let binding = if let Some(binding) = cached {
        binding
    } else {
        let mut mip_material = original_material.clone();
        let mip_image = filtered_image(source_image, base)?;
        let mip_image = world.resource_mut::<Assets<Image>>().add(mip_image);
        mip_material.base_color_texture = Some(mip_image);
        let filtered = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(mip_material);
        let binding = Binding { original, filtered };
        world.resource_mut::<Variants>().0 = Some(binding.clone());
        binding
    };
    world
        .entity_mut(part)
        .insert(MeshMaterial3d(binding.filtered));
    Ok(())
}

fn material(world: &World, root: Entity) -> Result<(Entity, Handle<StandardMaterial>)> {
    let mut pending = vec![root];
    let mut matched = None;
    while let Some(entity) = pending.pop() {
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
        if !world
            .get::<GltfMaterialName>(entity)
            .is_some_and(|name| name.0 == MATERIAL)
        {
            continue;
        }
        let body = world
            .get::<ChildOf>(entity)
            .and_then(|owner| world.get::<Name>(owner.parent()));
        let mesh = world
            .get::<Mesh3d>(entity)
            .and_then(|mesh| world.resource::<Assets<Mesh>>().get(&mesh.0));
        let material = world.get::<MeshMaterial3d<StandardMaterial>>(entity);
        if body.is_none_or(|body| body.as_str() != "body")
            || mesh
                .and_then(Mesh::indices)
                .is_none_or(|indices| indices.len() != INDICES)
            || matched.is_some()
        {
            return Err("Изменился единственный исходный примитив ковролина".into());
        }
        matched = material.map(|material| (entity, material.0.clone()));
    }
    matched.ok_or_else(|| "Не найден подлинный примитив ковролина Lexus".into())
}

fn image_base(image: &Image) -> Result<&[u8]> {
    let descriptor = &image.texture_descriptor;
    let extent = descriptor.size;
    if descriptor.dimension != TextureDimension::D2
        || descriptor.format != TextureFormat::Rgba8UnormSrgb
        || descriptor.mip_level_count != 1
        || descriptor.sample_count != 1
        || extent.width != SIZE as u32
        || extent.height != SIZE as u32
        || extent.depth_or_array_layers != 1
    {
        return Err("Изменились размер или формат исходного RGBA ковролина".into());
    }
    let base = image
        .data
        .as_deref()
        .ok_or("Нет байтов исходной карты ковролина")?;
    if base.len() != SIZE * SIZE * 4 || format!("{:x}", Sha256::digest(base)) != BASE_SHA {
        return Err("Не совпал SHA исходных RGBA-текселей ковролина".into());
    }
    Ok(base)
}

fn filtered_image(image: &Image, base: &[u8]) -> Result<Image> {
    let mut filtered = image.clone();
    let ImageSampler::Descriptor(sampler) = &mut filtered.sampler else {
        return Err("Нет исходного семплера встроенной карты ковролина".into());
    };
    sampler.min_filter = ImageFilterMode::Linear;
    sampler.mipmap_filter = ImageFilterMode::Linear;
    sampler.lod_min_clamp = 0.0;
    sampler.lod_max_clamp = LEVELS.saturating_sub(1) as f32;
    filtered.texture_descriptor.mip_level_count = LEVELS;
    filtered.data =
        Some(opaque_srgb_mips(base, SIZE).ok_or("Нельзя построить непрозрачные уровни ковролина")?);
    Ok(filtered)
}
