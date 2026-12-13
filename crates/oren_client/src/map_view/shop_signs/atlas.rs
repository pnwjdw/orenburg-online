//! Swash outlines and eight original pictograms in a single sRGB atlas.

use super::{Mark, Style};
use bevy::{
    asset::RenderAssetUsages,
    image::ImageSampler,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use std::{collections::BTreeMap, io};
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
    zeno::Format,
};

pub(super) const WIDTH: usize = 480;
pub(super) const HEIGHT: usize = 96;
const COLUMNS: usize = 4;
const AREA: usize = WIDTH * HEIGHT;

#[derive(Default)]
pub(super) struct Grid {
    width: usize,
    height: usize,
}

impl Grid {
    pub fn new(count: usize) -> Self {
        Self {
            width: WIDTH * count.min(COLUMNS),
            height: HEIGHT * count.div_ceil(COLUMNS),
        }
    }

    pub(super) fn origin(slot: usize) -> [usize; 2] {
        [slot % COLUMNS * WIDTH, slot / COLUMNS * HEIGHT]
    }

    pub fn uv(&self, slot: usize) -> [[f32; 2]; 4] {
        let [x, y] = Self::origin(slot);
        // Keep a full texel gutter at each edge, including the side walls.
        let u = |i: usize| (x + i) as f32 / self.width as f32;
        let v = |i: usize| (y + i) as f32 / self.height as f32;
        [
            [u(1), v(HEIGHT - 1)],
            [u(WIDTH - 1), v(HEIGHT - 1)],
            [u(WIDTH - 1), v(1)],
            [u(1), v(1)],
        ]
    }

    pub fn render(&self, styles: &BTreeMap<Style, usize>) -> io::Result<Image> {
        let font = FontRef::from_index(crate::font_asset::BUNDLED, 0)
            .ok_or_else(|| io::Error::other("Недоступен шрифт вывесок"))?;
        let mut pixels = vec![255; 4 * self.width * self.height];
        let mut context = ScaleContext::new();
        for (style, &slot) in styles {
            let [x, y] = Self::origin(slot);
            let coverage = stencil(style, font, &mut context);
            for (row, line) in coverage.as_chunks::<WIDTH>().0.iter().enumerate() {
                let start = ((y + row) * self.width + x) * 4;
                for (pixel, &alpha) in pixels[start..].as_chunks_mut::<4>().0.iter_mut().zip(line) {
                    let a = u32::from(alpha);
                    for (i, channel) in pixel[..3].iter_mut().enumerate() {
                        let fg = u32::from(style.foreground[i]);
                        let bg = u32::from(style.background[i]);
                        *channel = ((fg * a + bg * (255 - a) + 127) / 255) as u8;
                    }
                }
            }
        }
        let mut image = Image::new(
            Extent3d {
                width: self.width as u32,
                height: self.height as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            pixels,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.sampler = ImageSampler::linear();
        Ok(image)
    }
}

fn stencil(style: &Style, font: FontRef<'_>, context: &mut ScaleContext) -> Vec<u8> {
    let mut mask = vec![0; AREA];
    for y in 10..86 {
        for x in 10..86 {
            // Four coverage samples avoid stair-stepping on diagonals and rings.
            let mut covered = 0;
            for dx in [0.25, 0.75] {
                for dy in [0.25, 0.75] {
                    let p = (Vec2::new(x as f32 + dx, y as f32 + dy) - Vec2::splat(48.0)) / 32.0;
                    covered += usize::from(icon(style.mark, p));
                }
            }
            mask[y * WIDTH + x] = (255 * covered / 4) as u8;
        }
    }
    for y in 18..78 {
        mask[y * WIDTH + 94] = 132;
        mask[y * WIDTH + 95] = 132;
    }
    let text = style.name.to_uppercase();
    let charmap = font.charmap();
    let glyphs: Vec<_> = text.chars().map(|c| charmap.map(c)).collect();
    let advances = |size| {
        let metrics = font.glyph_metrics(&[]).scale(size);
        glyphs
            .iter()
            .map(|&glyph| metrics.advance_width(glyph))
            .sum::<f32>()
    };
    let size = (64.0 * 350.0 / advances(64.0).max(1.0)).min(64.0);
    let mut pen = 287.0 - advances(size) * 0.5;
    let baseline = (48.0 + 0.35 * size).round() as i32;
    let metrics = font.glyph_metrics(&[]).scale(size);
    let mut scaler = context.builder(font).size(size).hint(true).build();
    for &glyph in &glyphs {
        if let Some(bitmap) = Render::new(&[Source::Outline])
            .format(Format::Alpha)
            .render(&mut scaler, glyph)
        {
            let place = bitmap.placement;
            for row in 0..place.height {
                let y = baseline - place.top + row as i32;
                for col in 0..place.width {
                    let x = pen.round() as i32 + place.left + col as i32;
                    if (103..WIDTH as i32 - 6).contains(&x) && (4..HEIGHT as i32 - 4).contains(&y) {
                        let index = y as usize * WIDTH + x as usize;
                        let ink = bitmap.data[(row * place.width + col) as usize];
                        mask[index] = mask[index].max(ink);
                        // Thicken a regular outline by one pixel for street viewing distances.
                        mask[index + 1] = mask[index + 1].max(ink);
                    }
                }
            }
        }
        pen += metrics.advance_width(glyph);
    }
    mask
}

fn icon(mark: Mark, point: Vec2) -> bool {
    let Vec2 { x, y } = point;
    let u = x.abs();
    let v = y.abs();
    match mark {
        Mark::Diamond => (0.58..1.02).contains(&(u + v)),
        Mark::Peak => {
            ((u * 1.65 - y - 0.76).abs() < 0.27 && y < 0.79)
                || (u < 0.51 && (y - 0.27).abs() < 0.115)
        }
        Mark::Orbit => {
            (0.63..0.87).contains(&point.length()) || ((x + y).abs() < 0.17 && u.max(v) < 0.87)
        }
        Mark::Bars => ((u - 0.52).abs() < 0.145 && v < 0.8) || (u < 0.5 && v < 0.13),
        Mark::Fork => ((u + y).abs() < 0.18 && u < 0.76) || (u < 0.13 && (0.0..0.87).contains(&y)),
        Mark::Stack => (v < 0.12 && u < 0.63) || ((v - 0.51).abs() < 0.12 && u < 0.64 + y * 0.42),
        Mark::Six => {
            let arc = (point - Vec2::new(0.0, 0.31)).length();
            (0.3..0.61).contains(&arc)
                || ((x + 0.65 * y + 0.34).abs() < 0.178 && (-0.94..0.32).contains(&y))
        }
        Mark::Cross => u.min(v) < 0.29 && u.max(v) < 0.89,
    }
}
