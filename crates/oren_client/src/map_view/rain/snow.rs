//! A flake is a small, slowly settling cluster. Like the drops, it lives in
//! a fixed world cell and uses the server presentation clock, including pauses.

use super::{CELL_M, HEIGHT_M, Precipitation, unit};
use bevy::{
    asset::RenderAssetUsages,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

pub(super) fn flake(
    camera: &Transform,
    weather: Precipitation,
    x: i32,
    z: i32,
    seed: u32,
) -> [Vec3; 4] {
    let size = unit(seed ^ 0xb62b_a731);
    let speed = 0.72 + 0.66 * size + 0.20 * unit(seed ^ 0x3d76_5abd);
    let bottom = camera.translation.y - 0.5 * HEIGHT_M;
    let offset = f64::from(HEIGHT_M * unit(seed ^ 0x6e78_d351) - bottom);
    let y =
        (offset - weather.time_seconds * f64::from(speed)).rem_euclid(f64::from(HEIGHT_M)) as f32;
    let elapsed = (0.5 * HEIGHT_M - y) / speed;
    // Sample the wind only over the local flight. Applying the instantaneous
    // gust to the entire server uptime would teleport flakes on each change.
    let wind = Vec2::from_array(weather.wind_xz_mps).clamp_length_max(10.0);
    let drift = (wind * (0.39 * elapsed)).clamp_length_max(CELL_M * 1.5);
    let phase = std::f32::consts::TAU * unit(seed ^ 0xae91_8c7d)
        + elapsed * (1.3 + 2.4 * unit(seed ^ 0xd354_574b));
    let (sin, cos) = phase.sin_cos();
    let centre = Vec3::new(
        (x as f32 + unit(seed ^ 0x2c1b_3c6d)) * CELL_M + drift.x + 0.13 * sin,
        bottom + y,
        (z as f32 + unit(seed ^ 0x83d2_e9f1)) * CELL_M + drift.y + 0.09 * cos,
    );
    let radius = 0.010 + 0.019 * size;
    let right = *camera.right();
    let up = *camera.up();
    let side = (right * cos + up * sin) * radius;
    let top = (up * cos - right * sin) * (radius * (0.76 + 0.22 * sin));
    [
        centre - side - top,
        centre + side - top,
        centre - side + top,
        centre + side + top,
    ]
}

// One immutable 32 × 16 texture keeps liquid and frozen particles in the
// same mesh and draw call. The left tile preserves the rain colour and alpha.
const SIZE: u32 = 16;
pub(super) const RAIN_UV: [[f32; 2]; 4] = [[0.25, 0.5]; 4];
pub(super) const SNOW_UV: [[f32; 2]; 4] = [
    [0.515625, 0.96875],
    [0.984375, 0.96875],
    [0.515625, 0.03125],
    [0.984375, 0.03125],
];

fn pixel(x: u32, y: u32) -> [u8; 4] {
    if x < SIZE {
        return [194, 217, 240, 107];
    }
    let point = (Vec2::new((x - SIZE) as f32, y as f32) + Vec2::splat(0.5)) * (2.0 / SIZE as f32)
        - Vec2::ONE;
    let radius = point.length();
    let angle = point.y.atan2(point.x);
    let rim = 0.78 + 0.08 * (6.0 * angle).cos() + 0.04 * (3.0 * angle).sin();
    let fade = ((rim - radius) / 0.53).clamp(0.0, 1.0);
    let alpha = fade * fade * (3.0 - 2.0 * fade);
    [235, 244, 255, (alpha * 222.0) as u8]
}

pub(super) fn atlas() -> Image {
    let pixels = (0..SIZE)
        .flat_map(|y| (0..2 * SIZE).flat_map(move |x| pixel(x, y)))
        .collect();
    Image::new(
        Extent3d {
            width: 2 * SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}
