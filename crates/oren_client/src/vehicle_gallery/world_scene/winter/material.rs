//! Two reusable masks. Pane UVs put the strongest frost along the frame;
//! the snow tint varies slightly over the roof and other exposed panels.

use super::{LEVELS, Levels};
use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use std::collections::BTreeMap;

const SIZE: u32 = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layer {
    Snow,
    Glass,
    Windscreen,
}

impl Layer {
    pub(super) fn level(self, levels: Levels) -> u8 {
        match self {
            Self::Snow => levels.snow,
            Self::Glass => levels.frost,
            Self::Windscreen => levels.windscreen,
        }
    }
}

#[derive(Default)]
pub(super) struct Palette {
    textures: BTreeMap<bool, Handle<Image>>,
    materials: BTreeMap<(bool, u8), Handle<StandardMaterial>>,
}

impl Palette {
    pub(super) fn get(
        &mut self,
        world: &mut World,
        layer: Layer,
        level: u8,
    ) -> Handle<StandardMaterial> {
        let snow = layer == Layer::Snow;
        let texture = self
            .textures
            .entry(snow)
            .or_insert_with(|| world.resource_mut::<Assets<Image>>().add(mask(snow)));
        self.materials
            .entry((snow, level))
            .or_insert_with(|| {
                let amount = level as f32 / LEVELS;
                world
                    .resource_mut::<Assets<StandardMaterial>>()
                    .add(StandardMaterial {
                        base_color: if snow {
                            Color::srgba(0.96, 0.98, 1.0, amount * 0.98)
                        } else {
                            Color::srgba(0.81, 0.91, 1.0, amount * 0.76)
                        },
                        base_color_texture: Some(texture.clone()),
                        alpha_mode: AlphaMode::Blend,
                        perceptual_roughness: if snow { 0.91 } else { 0.49 },
                        reflectance: if snow { 0.28 } else { 0.58 },
                        depth_bias: 12.0,
                        double_sided: true,
                        cull_mode: None,
                        ..default()
                    })
            })
            .clone()
    }
}

fn pixel(snow: bool, x: u32, y: u32) -> [u8; 4] {
    let u = (x as f32 + 0.5) / SIZE as f32;
    let v = (y as f32 + 0.5) / SIZE as f32;
    let mut hash = (x + SIZE * y).wrapping_mul(0x9e37_79b9);
    hash = (hash ^ (hash >> 16)).wrapping_mul(0x85eb_ca6b);
    let grain = (hash >> 24) as f32 / 255.0;
    let wave = (u * 19.0 + (v * 11.0).sin()).cos() * (v * 28.0 + u * 7.0).sin();
    let shade = (241.0 + 9.0 * grain + 5.0 * wave) as u8;
    let opacity = if snow {
        0.95 + 0.04 * wave + 0.01 * grain
    } else {
        let rim = (u - 0.5).abs().max((v - 0.5).abs()) * 2.0;
        0.13 + 0.14 * grain + (0.76 + 0.17 * wave) * rim.powi(3)
    };
    [shade, shade, 255, (255.0 * opacity.clamp(0.0, 1.0)) as u8]
}

fn mask(snow: bool) -> Image {
    let pixels = (0..SIZE)
        .flat_map(|y| (0..SIZE).flat_map(move |x| pixel(snow, x, y)))
        .collect();
    Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}
