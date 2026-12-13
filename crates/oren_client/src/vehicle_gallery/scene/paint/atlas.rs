use super::Result;
use bevy::{prelude::*, render::render_resource::TextureFormat};

mod remap;
pub(super) use remap::Stock;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Forklift,
    Combine,
    Remap(Stock),
}

pub(super) fn recolor(source: &Image, rgb: [f32; 3], kind: Kind) -> Result<Image> {
    let [width, height] = match kind {
        Kind::Forklift => [512, 512],
        Kind::Combine => [2048, 2048],
        Kind::Remap(stock) => [stock.width(), stock.height()],
    };
    let descriptor = &source.texture_descriptor;
    let size = descriptor.size;
    if size.width as usize != width
        || size.height as usize != height
        || size.depth_or_array_layers != 1
        || descriptor.mip_level_count != 1
        || descriptor.format != TextureFormat::Rgba8UnormSrgb
    {
        return Err("Формат исходного атласа окраски изменился".into());
    }
    let source_pixels = source
        .data
        .as_deref()
        .ok_or("Атлас окраски ещё не загружен")?
        .as_chunks::<4>()
        .0;
    let mut result = source.clone();
    let data = result
        .data
        .as_mut()
        .ok_or("Атлас окраски ещё не загружен")?;
    if data.len() != width * height * 4 {
        return Err("Неверный размер атласа окраски".into());
    }
    for (index, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let [red, green, blue] = [pixel[0], pixel[1], pixel[2]].map(f32::from);
        let (coverage, lightness) = match kind {
            Kind::Forklift => {
                if !body_island(index % width, index / width)
                    || red <= green
                    || green <= blue
                    || green < red * 0.42
                {
                    continue;
                }
                (((green - blue) / 52.0).clamp(0.0, 1.0), red)
            }
            Kind::Combine => {
                let chroma = green - red.max(blue);
                // The pinned atlas shares yellow trim, warning decals, glass and
                // the controls with the green body. Mask that pigment only.
                if chroma <= 14.0 || red > green * 0.72 || blue > green * 0.78 {
                    continue;
                }
                (((chroma - 14.0) / 38.0).clamp(0.0, 1.0), green)
            }
            Kind::Remap(stock) => {
                stock.paint(index % width, index / width, [red, green, blue], |x, y| {
                    let [r, g, b, _] = source_pixels[y * width + x];
                    [r, g, b].map(f32::from)
                })
            }
        };
        // Preserve the original alpha and transitions into neutral wear.
        for (channel, target) in pixel.iter_mut().zip(rgb) {
            *channel = (f32::from(*channel) * (1.0 - coverage) + lightness * target * coverage)
                .round() as u8;
        }
    }
    Ok(result)
}

// These are the amber exterior UV islands of the pinned forklift body map.
// The separate control lights, warning reflectors and trim stay stock.
fn body_island(x: usize, y: usize) -> bool {
    y >= 409
        || (20..91).contains(&x) && (136..200).contains(&y)
        || (85..190).contains(&x) && (106..163).contains(&y)
        || (310..369).contains(&x) && (90..157).contains(&y)
        || (266..326).contains(&x) && (186..324).contains(&y)
        || (278..369).contains(&x) && (300..398).contains(&y)
        || (340..366).contains(&x) && (231..271).contains(&y)
}
