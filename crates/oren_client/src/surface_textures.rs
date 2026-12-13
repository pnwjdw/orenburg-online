//! Procedural, tileable PBR detail for world surfaces: aggregate grain for
//! asphalt/concrete and a brick bond for masonry. Generated once at startup
//! (no downloads), with full mip chains and anisotropic filtering so large
//! tiled ground does not shimmer.

use bevy::{
    asset::RenderAssetUsages,
    image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor},
    math::Affine2,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

/// Metres covered by one repeat of the grain texture.
pub(crate) const GRAIN_TILE_METRES: f32 = 2.0;
/// Size of a repeating city grass material patch.
pub(crate) const GRASS_TILE_METRES: f32 = 8.0;
/// Metres covered by one repeat of the brick texture.
pub(crate) const BRICK_TILE_METRES: f32 = 1.0;
pub(crate) const SIZE: usize = 512;

/// Shared surface textures.
#[derive(Resource, Clone)]
pub(crate) struct SurfaceTextures {
    grain_albedo: Handle<Image>,
    grain_normal: Handle<Image>,
    brick_albedo: Handle<Image>,
    brick_normal: Handle<Image>,
    panel_albedo: Handle<Image>,
    grass_albedo: Option<Handle<Image>>,
}

impl SurfaceTextures {
    /// Metric panel-wall finish shared by the original facade wall layout.
    pub(crate) fn panel_albedo(&self) -> &Handle<Image> {
        &self.panel_albedo
    }

    /// Neutral, repeating albedo shared by the arena and streamed paving.
    pub(crate) fn grain_albedo(&self) -> &Handle<Image> {
        &self.grain_albedo
    }

    /// Repeat natural variation only on source landcover classified as green.
    pub(crate) fn grass_albedo(&self) -> Option<&Handle<Image>> {
        self.grass_albedo.as_ref()
    }
}

pub(crate) struct SurfaceTexturesPlugin {
    pub(crate) city_grass: bool,
}
impl Plugin for SurfaceTexturesPlugin {
    fn build(&self, app: &mut App) {
        let city_grass = self.city_grass;
        app.add_systems(
            PreStartup,
            move |commands: Commands, images: ResMut<Assets<Image>>| {
                create_textures(commands, images, city_grass);
            },
        );
    }
}

fn create_textures(mut commands: Commands, mut images: ResMut<Assets<Image>>, city_grass: bool) {
    let grain = grain_height();
    let brick = brick_layout();
    commands.insert_resource(SurfaceTextures {
        grain_albedo: images.add(texture(grain_albedo(&grain), true)),
        grain_normal: images.add(texture(normal_map(&grain, 2.5), false)),
        brick_albedo: images.add(texture(brick_albedo(&brick), true)),
        brick_normal: images.add(texture(normal_map(&brick.height, 6.0), false)),
        panel_albedo: images.add(texture(panel_albedo(), true)),
        grass_albedo: city_grass.then(|| images.add(city_grass_image())),
    });
}

/// Recreate the authored grass image for a backend comparison before extraction.
pub(crate) fn city_grass_image() -> Image {
    texture(grass_albedo(), true)
}

/// Physically plausible material for a named development/world surface.
pub(crate) fn material(
    name: &str,
    color: [f32; 3],
    size: Vec3,
    textures: Option<&SurfaceTextures>,
) -> StandardMaterial {
    let mut material = StandardMaterial {
        base_color: Color::srgb(color[0], color[1], color[2]),
        perceptual_roughness: 0.9,
        reflectance: 0.35,
        ..Default::default()
    };
    let Some(textures) = textures else {
        return material;
    };
    let masonry = name.contains("wall");
    let tile = if masonry {
        BRICK_TILE_METRES
    } else {
        GRAIN_TILE_METRES
    };
    // Cuboid faces map 0..1; one transform keeps texel density close to real metres.
    let repeat = Vec2::new(size.x.max(size.z), size.y.max(size.z)) / tile;
    material.uv_transform = Affine2::from_scale(repeat.max(Vec2::splat(0.25)));
    if masonry {
        // The brick texture carries its own fired-clay and mortar colours.
        material.base_color = Color::WHITE;
        material.base_color_texture = Some(textures.brick_albedo.clone());
        material.normal_map_texture = Some(textures.brick_normal.clone());
        material.perceptual_roughness = 0.88;
    } else {
        material.base_color_texture = Some(textures.grain_albedo.clone());
        material.normal_map_texture = Some(textures.grain_normal.clone());
    }
    if name.contains("roof") {
        // Galvanised sheet: a dull metal, not painted plastic.
        material.metallic = 0.75;
        material.perceptual_roughness = 0.5;
    }
    material
}

// ---------------------------------------------------------------- noise

pub(super) fn hash(x: i64, y: i64, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65535.0
}

/// Value noise that repeats every `period` lattice cells (seamless tiling).
fn periodic_noise(x: f32, y: f32, period: i64, seed: u32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (x - fx, y - fy);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let (ix, iy) = (fx as i64, fy as i64);
    let at = |dx: i64, dy: i64| {
        hash(
            (ix + dx).rem_euclid(period),
            (iy + dy).rem_euclid(period),
            seed,
        )
    };
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * sx;
    let bottom = at(0, 1) + (at(1, 1) - at(0, 1)) * sx;
    top + (bottom - top) * sy
}

/// Tileable fractal noise in [0, 1] over a SIZE×SIZE texture.
fn fbm(x: usize, y: usize, base_period: i64, octaves: u32, seed: u32) -> f32 {
    let mut value = 0.0;
    let mut amplitude = 0.5;
    let mut total = 0.0;
    for octave in 0..octaves {
        let period = base_period << octave;
        let scale = period as f32 / SIZE as f32;
        value +=
            amplitude * periodic_noise(x as f32 * scale, y as f32 * scale, period, seed + octave);
        total += amplitude;
        amplitude *= 0.5;
    }
    value / total
}

// ---------------------------------------------------------------- content

fn grain_height() -> Vec<f32> {
    let mut height = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let broad = fbm(x, y, 8, 4, 11);
            let fine = fbm(x, y, 64, 3, 23);
            // Embedded aggregate stones.
            let stone = hash(x as i64 / 3, y as i64 / 3, 5);
            let pebble = if stone > 0.93 {
                (stone - 0.93) * 8.0
            } else {
                0.0
            };
            height.push(broad * 0.5 + fine * 0.4 + pebble * 0.35);
        }
    }
    height
}

fn grass_albedo() -> Vec<[f32; 3]> {
    let mut texels = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let patches = fbm(x, y, 4, 3, 231);
            let leaves = fbm(x, y, 72, 2, 269);
            let shade = (0.67 + 0.30 * patches + 0.12 * leaves).min(1.0);
            // Keep the texture neutral. The authored ground and climate supplies color.
            texels.push([shade; 3]);
        }
    }
    texels
}

fn grain_albedo(height: &[f32]) -> Vec<[f32; 3]> {
    height
        .iter()
        .enumerate()
        .map(|(index, h)| {
            let (x, y) = (index % SIZE, index / SIZE);
            let speck = hash(x as i64, y as i64, 77);
            let mut value = 0.86 + (h - 0.5) * 0.22;
            if speck > 0.992 {
                value += 0.25;
            } else if speck < 0.006 {
                value -= 0.3;
            }
            let stain = fbm(x, y, 4, 3, 91);
            value *= 0.92 + stain * 0.16;
            [value; 3]
        })
        .collect()
}

struct BrickLayout {
    height: Vec<f32>,
    tint: Vec<[f32; 3]>,
}

/// Running bond: 250×65 mm module with 10 mm recessed mortar, per-brick hue.
fn brick_layout() -> BrickLayout {
    let metres = BRICK_TILE_METRES / SIZE as f32;
    let (course, length, mortar) = (0.0625_f32, 0.25_f32, 0.01_f32);
    let mut height = Vec::with_capacity(SIZE * SIZE);
    let mut tint = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (u, v) = (x as f32 * metres, y as f32 * metres);
            let row = (v / course).floor();
            let offset = if row as i64 % 2 == 0 {
                0.0
            } else {
                length * 0.5
            };
            let column = ((u + offset) / length).floor();
            let (lu, lv) = ((u + offset) - column * length, v - row * course);
            let edge = lu.min(length - lu).min(lv).min(course - lv);
            let noise = fbm(x, y, 32, 3, 3);
            if edge < mortar * 0.5 {
                height.push(0.1 + noise * 0.05);
                // Linear albedo of cement mortar.
                let m = 0.30 + noise * 0.06;
                tint.push([m, m * 0.97, m * 0.92]);
            } else {
                let id = hash(column as i64 & 3, row as i64, 41);
                let bevel = (edge / 0.004).min(1.0);
                height.push(0.55 + 0.3 * bevel + noise * 0.15);
                let shade = 0.8 + id * 0.35 + (noise - 0.5) * 0.15;
                // Linear albedo of fired clay brick (about 0.28/0.09/0.06).
                tint.push([
                    0.28 * shade,
                    (0.085 + id * 0.025) * shade,
                    (0.055 + id * 0.015) * shade,
                ]);
            }
        }
    }
    BrickLayout { height, tint }
}

fn brick_albedo(brick: &BrickLayout) -> Vec<[f32; 3]> {
    brick.tint.clone()
}

fn normal_map(height: &[f32], strength: f32) -> Vec<[f32; 3]> {
    let at = |x: usize, y: usize| height[(y % SIZE) * SIZE + (x % SIZE)];
    let mut normals = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = at(x + 1, y) - at(x + SIZE - 1, y);
            let dy = at(x, y + 1) - at(x, y + SIZE - 1);
            let normal = Vec3::new(-dx * strength, -dy * strength, 1.0).normalize();
            normals.push((normal * 0.5 + Vec3::splat(0.5)).to_array());
        }
    }
    normals
}

/// Neutral stone blocks in a running bond with 250×125 mm modules.
pub(crate) fn paving_texture() -> Image {
    texture(paving_albedo(), true)
}

fn paving_albedo() -> Vec<[f32; 3]> {
    const WIDTH: usize = SIZE / 8;
    const DEPTH: usize = SIZE / 16;
    (0..SIZE * SIZE)
        .map(|i| {
            let (x, y) = (i % SIZE, i / SIZE);
            let row = y / DEPTH;
            let offset_x = (x + row % 2 * WIDTH / 2) % SIZE;
            let column = offset_x / WIDTH;
            let (u, v) = (offset_x % WIDTH, y % DEPTH);
            let edge = u.min(WIDTH - 1 - u).min(v).min(DEPTH - 1 - v);
            let grain = (hash(x as i64, y as i64, 89) - 0.5) * 0.085;
            let stone = 0.79 + 0.12 * hash(column as i64, row as i64, 93);
            let bevel = edge.min(4) as f32 * 0.25;
            let tone = 0.37 + (stone - 0.37) * bevel + grain;
            [tone * 0.98, tone, tone * 1.015]
        })
        .collect()
}

fn panel_albedo() -> Vec<[f32; 3]> {
    let edge_distance = |pixel: usize| (pixel as f32 + 0.5).min(SIZE as f32 - pixel as f32 - 0.5);
    let mut albedo = Vec::with_capacity(SIZE * SIZE);
    for y in 0..SIZE {
        for x in 0..SIZE {
            // One 3 m wide panel and one source floor per image repeat.
            let edge = edge_distance(x).min(edge_distance(y));
            let face = ((edge - 0.75) / 3.0).clamp(0.0, 1.0);
            let face = face * face * (3.0 - 2.0 * face);
            let concrete = 0.47 + (fbm(x, y, 8, 3, 43) - 0.5) * 0.085;
            let joint = 0.28 + (fbm(x, y, 16, 2, 73) - 0.5) * 0.05;
            let tone = joint + (concrete - joint) * face;
            albedo.push([tone, tone * 0.965, tone * 0.916]);
        }
    }
    albedo
}

// ---------------------------------------------------------------- images

fn to_srgb(value: f32) -> f32 {
    let c = value.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn next_mip(previous: &[[f32; 3]], size: usize, srgb: bool) -> Vec<[f32; 3]> {
    let half = size / 2;
    let mut next = Vec::with_capacity(half * half);
    for y in 0..half {
        for x in 0..half {
            let mut sum = [0.0; 3];
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let texel = previous[(y * 2 + dy) * size + x * 2 + dx];
                for channel in 0..3 {
                    sum[channel] += texel[channel] * 0.25;
                }
            }
            if !srgb {
                // Keep mipped normals unit length.
                let n = (Vec3::from_array(sum) * 2.0 - Vec3::ONE).normalize_or(Vec3::Z);
                sum = (n * 0.5 + Vec3::splat(0.5)).to_array();
            }
            next.push(sum);
        }
    }
    next
}

fn write_mip(data: &mut Vec<u8>, level: &[[f32; 3]], srgb: bool) {
    for texel in level {
        for channel in texel {
            let value = if srgb {
                to_srgb(*channel)
            } else {
                channel.clamp(0.0, 1.0)
            };
            data.push((value * 255.0 + 0.5) as u8);
        }
        data.push(255);
    }
}

/// Keep the exact RGBA8 base, then filter the opaque sRGB image in linear light.
pub(crate) fn opaque_srgb_mips(base: &[u8], mut side: usize) -> Option<Vec<u8>> {
    let pixel_count = side.checked_mul(side)?;
    if !side.is_power_of_two() || base.len() != pixel_count.checked_mul(4)? {
        return None;
    }
    let pixels = base.as_chunks::<4>().0;
    if pixels.iter().any(|pixel| pixel[3] != 255) {
        return None;
    }
    let decode = |byte: u8| {
        let gray = bevy::color::Srgba::rgb_u8(byte, byte, byte);
        bevy::color::LinearRgba::from(gray).red
    };
    let linear: [f32; 256] = std::array::from_fn(|value| decode(value as u8));
    let mut level = pixels
        .iter()
        .map(|pixel| [pixel[0], pixel[1], pixel[2]].map(|value| linear[usize::from(value)]))
        .collect::<Vec<_>>();
    let mut data = Vec::with_capacity(pixel_count.checked_mul(6)?);
    data.extend_from_slice(base);
    while side > 1 {
        level = next_mip(&level, side, true);
        side /= 2;
        write_mip(&mut data, &level, true);
    }
    Some(data)
}

/// Upload texels with a complete box-filtered mip chain.
pub(crate) fn texture(texels: Vec<[f32; 3]>, srgb: bool) -> Image {
    let mut levels = vec![texels];
    let mut size = SIZE;
    while size > 1 {
        let previous = levels.last().map_or(&[][..], Vec::as_slice);
        levels.push(next_mip(previous, size, srgb));
        size /= 2;
    }
    let mut data = Vec::new();
    for level in &levels {
        write_mip(&mut data, level, srgb);
    }
    let mut image = Image::new_uninit(
        Extent3d {
            width: SIZE as u32,
            height: SIZE as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        if srgb {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        },
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = levels.len() as u32;
    image.data = Some(data);
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 16,
        ..Default::default()
    });
    image
}
