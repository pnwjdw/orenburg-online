//! One original, deterministic atlas for the close broadleaf canopy.

use bevy::{
    asset::RenderAssetUsages,
    image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    math::Vec2,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

const CELL: usize = 128;
const MIP_LEVELS: u32 = 5;
const GUTTER: f32 = 8.0;
pub(super) const CUTOUT: f32 = 0.5;

pub(super) fn uv(sprig: bool, local: [f32; 2]) -> [f32; 2] {
    let offset = if sprig { CELL as f32 } else { 0.0 };
    let inside = |v: f32| GUTTER + (CELL as f32 - GUTTER * 2.0) * v.clamp(0.0, 1.0);
    [
        (offset + inside(local[0])) / (2 * CELL) as f32,
        inside(local[1]) / CELL as f32,
    ]
}

#[derive(Clone, Copy)]
struct Leaf {
    center: Vec2,
    direction: Vec2,
    length: f32,
    width: f32,
    tint: f32,
}

impl Leaf {
    fn shade(self, at: Vec2) -> Option<f32> {
        let relative = at - self.center;
        let along = relative.dot(self.direction) / self.length;
        let side = relative.perp_dot(self.direction) / self.width;
        let taper = 1.0 - 0.24 * along.clamp(-1.0, 1.0);
        if along.mul_add(along, (side / taper).powi(2)) > 1.0 {
            return None;
        }
        let midrib = if side.abs() < 0.11 { 0.065 } else { 0.0 };
        let veins = 0.035 * (14.0 * along + side.abs() * 2.3).sin();
        Some(self.tint + midrib + veins - 0.055 * side.abs())
    }
}

fn sprig() -> [Leaf; 13] {
    std::array::from_fn(|index| {
        let knot = (index / 2) as f32;
        if index == 12 {
            return Leaf {
                center: Vec2::new(0.53, 0.22),
                direction: Vec2::new(0.13, -0.99).normalize(),
                length: 0.11,
                width: 0.05,
                tint: 0.95,
            };
        }
        let left = if index % 2 == 0 { -1.0 } else { 1.0 };
        let y = 0.80 - knot * 0.092 - if left < 0.0 { 0.034 } else { 0.0 };
        let variation = (knot * 1.57 + left).sin();
        Leaf {
            center: Vec2::new(stem_x(y) + left * (0.133 + 0.015 * variation), y - 0.055),
            direction: Vec2::new(left * (0.84 + 0.07 * variation), -0.55).normalize(),
            length: 0.145 + 0.022 * variation - knot * 0.004,
            width: 0.065 + 0.009 * variation,
            tint: 0.78 + 0.16 * index as f32 / 12.0 + 0.035 * variation,
        }
    })
}

fn stem_x(y: f32) -> f32 {
    (y * 5.2 - 1.18).sin().mul_add(0.035, 0.50)
}

fn variation(x: usize, y: usize) -> f32 {
    let hash = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
    let hash = (hash ^ (hash >> 13)).wrapping_mul(0x5bd1_e995);
    (hash & 255) as f32 / 255.0
}

fn quantized(shade: f32, alpha: u8) -> [u8; 4] {
    // A linear reflectance multiplier. Keep colour even in the transparent
    // gutters so linear filtering cannot bring a black fringe onto a leaf.
    let level = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let warm = (shade - 0.8) * 0.34;
    [
        level(shade + warm),
        level(shade),
        level(shade - warm),
        alpha,
    ]
}

fn texels() -> Vec<[u8; 4]> {
    let leaves = sprig();
    let size = CELL as f32 - 2.0 * GUTTER;
    let mut base = Vec::with_capacity(2 * CELL * CELL);
    for y in 0..CELL {
        for column in 0..2 * CELL {
            let x = column % CELL;
            let grain = 0.15 * variation(x / 3, y / 3) + 0.08 * variation(x, y);
            if column < CELL {
                base.push(quantized(0.66 + grain, 255));
                continue;
            }
            let p = Vec2::new(x as f32 + 0.5 - GUTTER, y as f32 + 0.5 - GUTTER) / size;
            let top = leaves.iter().rev().find_map(|&leaf| leaf.shade(p));
            let near_stem = (0.20..=0.89).contains(&p.y) && (p.x - stem_x(p.y)).abs() < 0.009;
            base.push(top.map_or_else(
                || {
                    if near_stem {
                        quantized(0.67, 255)
                    } else {
                        quantized(0.83, 0)
                    }
                },
                |shade| quantized(shade + grain * 0.20, 255),
            ));
        }
    }
    base
}

fn mip_chain() -> Vec<u8> {
    let mut data = Vec::with_capacity(2 * CELL * CELL * 4 * 4 / 3);
    let mut pixels = texels();
    let mut height = CELL;
    for level in 0..MIP_LEVELS {
        data.extend(pixels.iter().flatten().copied());
        if level + 1 == MIP_LEVELS {
            break;
        }
        let width = height * 2;
        let half = height / 2;
        let mut next = Vec::with_capacity(2 * half * half);
        for y in 0..half {
            for x in 0..2 * half {
                let origin = (y * width + x) * 2;
                let samples =
                    [origin, origin + 1, origin + width, origin + width + 1].map(|i| pixels[i]);
                let mut color: [u8; 4] = std::array::from_fn(|channel| {
                    (samples.iter().map(|p| u16::from(p[channel])).sum::<u16>() / 4) as u8
                });
                let peak = samples.into_iter().map(|p| p[3]).max().unwrap_or(0);
                // A small coverage bias holds thin leaves through reduction.
                color[3] = color[3].max((u16::from(peak) * 3 / 5) as u8);
                next.push(color);
            }
        }
        pixels = next;
        height = half;
    }
    data
}

pub(super) fn atlas() -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: (2 * CELL) as u32,
            height: CELL as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = MIP_LEVELS;
    image.data = Some(mip_chain());
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::ClampToEdge,
        address_mode_v: ImageAddressMode::ClampToEdge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        lod_max_clamp: (MIP_LEVELS - 1) as f32,
        ..Default::default()
    });
    image
}
