//! Draw the nearest LOD of built map tiles in a north-up PNG.

use crate::{
    chunks::{CHUNK_MM, PointMm},
    material::MapMaterial,
    projection::HorizontalPoint,
    tile_data::Tile,
};
use std::{io, ops::Range};

const MAX_AXIS: u32 = 16_384;
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Extents in local metres and output dimensions in pixels.
#[derive(Clone, Copy, Debug)]
pub struct PreviewOptions {
    /// Northwest corner. Local X increases east and Z increases south.
    pub north_west: HorizontalPoint,
    /// Southeast corner.
    pub south_east: HorizontalPoint,
    /// Width and height in pixels.
    pub size: [u32; 2],
}

/// A streaming tile compositor with one palette index per image pixel.
pub struct Preview {
    origin: [i64; 2],
    span: [i64; 2],
    size: [u32; 2],
    pixels: Vec<u8>,
}

#[repr(u8)]
#[derive(Clone, Copy)]
enum Layer {
    Background,
    Terrain,
    Green,
    Water,
    Sidewalk,
    Road,
    Rail,
    Markings,
    Roof,
}

// Palette order also determines visibility where surfaces overlap.
const PALETTE: [[u8; 3]; 9] = [
    [28, 36, 39],
    [217, 209, 182],
    [132, 168, 122],
    [82, 145, 185],
    [191, 182, 166],
    [250, 240, 211],
    [83, 91, 97],
    [255, 253, 241],
    [166, 105, 83],
];

impl From<MapMaterial> for Layer {
    fn from(material: MapMaterial) -> Self {
        match material {
            MapMaterial::Terrain => Self::Terrain,
            MapMaterial::Water => Self::Water,
            MapMaterial::Road => Self::Road,
            MapMaterial::Sidewalk => Self::Sidewalk,
            MapMaterial::BuildingWall => Self::Background,
            MapMaterial::BuildingRoof => Self::Roof,
            MapMaterial::Rail => Self::Rail,
            MapMaterial::Green => Self::Green,
            MapMaterial::RoadMarking => Self::Markings,
        }
    }
}
impl Preview {
    /// Allocate an empty preview. Extents are snapped to native millimetres.
    ///
    /// The pixel budget is 64 MiB, with up to 16,384 pixels on either axis.
    pub fn new(options: PreviewOptions) -> io::Result<Self> {
        let point = |coord| -> io::Result<[i64; 2]> {
            let point = PointMm::from_projection(coord)
                .ok_or_else(|| bad_options("Граница карты вне диапазона локальных координат"))?;
            Ok([i64::from(point.x), i64::from(point.z)])
        };
        let origin = point(options.north_west)?;
        let finish = point(options.south_east)?;
        let span = [finish[0] - origin[0], finish[1] - origin[1]];
        let [width, height] = options.size;
        let pixels = u64::from(width) * u64::from(height);
        if span[0] <= 0 || span[1] <= 0 {
            return Err(bad_options(
                "Границы должны идти от северо-запада к юго-востоку",
            ));
        }
        if width == 0 || height == 0 || width > MAX_AXIS || height > MAX_AXIS || pixels > MAX_PIXELS
        {
            return Err(bad_options(
                "Размер изображения выходит за допустимый диапазон",
            ));
        }
        Ok(Self {
            origin,
            span,
            size: options.size,
            pixels: vec![Layer::Background as u8; pixels as usize],
        })
    }

    /// Composite one built tile. Tiles may arrive in any order.
    pub fn add_tile(&mut self, tile: &Tile) -> io::Result<()> {
        let corner = [
            i64::from(tile.id.x) * CHUNK_MM,
            i64::from(tile.id.z) * CHUNK_MM,
        ];
        if (0..2).any(|axis| {
            corner[axis] >= self.origin[axis] + self.span[axis]
                || corner[axis] + CHUNK_MM <= self.origin[axis]
        }) {
            return Ok(());
        }

        let facets = &tile.lods[0];
        for facet in facets {
            read_material(facet.material, tile)?;
            if facet.triangle.iter().any(|&[x, _, z]| {
                !(0..=CHUNK_MM).contains(&i64::from(x)) || !(0..=CHUNK_MM).contains(&i64::from(z))
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Грань выходит за пределы тайла {:?}", tile.id),
                ));
            }
        }
        let offset = [corner[0] - self.origin[0], corner[1] - self.origin[1]];
        let [width, height] = self.size.map(i64::from);
        for facet in facets {
            let layer = Layer::from(read_material(facet.material, tile)?);
            if matches!(layer, Layer::Background) {
                continue;
            }
            let vertices = facet.triangle.map(|[x, _, z]| {
                [
                    (offset[0] + i64::from(x)) * width,
                    (offset[1] + i64::from(z)) * height,
                ]
            });
            self.draw(vertices, layer);
        }
        Ok(())
    }

    /// Emit an indexed sRGB PNG with a stable palette and row order.
    pub fn write_png(&self, output: impl io::Write) -> io::Result<()> {
        let [width, height] = self.size;
        let mut png = png::Encoder::new(output, width, height);
        png.set_color(png::ColorType::Indexed);
        png.set_depth(png::BitDepth::Eight);
        png.set_source_srgb(png::SrgbRenderingIntent::RelativeColorimetric);
        png.set_palette(PALETTE.as_flattened());
        let mut writer = png.write_header().map_err(io::Error::other)?;
        writer
            .write_image_data(&self.pixels)
            .map_err(io::Error::other)?;
        writer.finish().map_err(io::Error::other)
    }

    fn draw(&mut self, mut vertices: [[i64; 2]; 3], layer: Layer) {
        let [a, b, c] = vertices;
        let winding = Edge::new(a, b).at([2 * c[0], 2 * c[1]]);
        if winding == 0 {
            return;
        }
        if winding < 0 {
            vertices.swap(1, 2);
        }

        let [a, b, c] = vertices;
        let edges = [Edge::new(a, b), Edge::new(b, c), Edge::new(c, a)];
        let columns = pixel_range([a[0], b[0], c[0]], self.span[0], self.size[0]);
        let rows = pixel_range([a[1], b[1], c[1]], self.span[1], self.size[1]);
        let thin = matches!(
            layer,
            Layer::Sidewalk | Layer::Road | Layer::Rail | Layer::Markings
        );
        // The bounding ranges test the rectangle's two normals. Thin surfaces also test
        // the pixel corner farthest inside each triangle edge. Subtract one for strict
        // positive overlap, so a shared line alone does not paint the neighbouring cell.
        let allowance = edges.each_ref().map(|edge| {
            if thin {
                i128::from(edge.dx.abs()) * i128::from(self.span[1])
                    + i128::from(edge.dy.abs()) * i128::from(self.span[0])
                    - 1
            } else {
                0
            }
        });
        for row in rows {
            let line = row * self.size[0] as usize;
            let sample_y = (2 * row as i64 + 1) * self.span[1];
            for column in columns.clone() {
                let sample = [(2 * column as i64 + 1) * self.span[0], sample_y];
                let covered = edges
                    .iter()
                    .zip(allowance)
                    .all(|(edge, allowance)| edge.at(sample) + allowance >= 0);
                if covered {
                    let pixel = &mut self.pixels[line + column];
                    *pixel = (*pixel).max(layer as u8);
                }
            }
        }
    }
}

fn read_material(id: u16, tile: &Tile) -> io::Result<MapMaterial> {
    MapMaterial::try_from(id).map_err(|id| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Неизвестный материал {id} в тайле {:?}", tile.id),
        )
    })
}
fn bad_options(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn pixel_range(coordinates: [i64; 3], span: i64, pixels: u32) -> Range<usize> {
    let [a, b, c] = coordinates;
    let min = a.min(b).min(c).div_euclid(span);
    let max = (a.max(b).max(c) + span - 1).div_euclid(span);
    let clamp = |pixel: i64| pixel.clamp(0, i64::from(pixels)) as usize;
    clamp(min)..clamp(max)
}

struct Edge {
    origin: [i64; 2],
    dx: i64,
    dy: i64,
}

impl Edge {
    fn new(origin: [i64; 2], end: [i64; 2]) -> Self {
        Self {
            origin,
            dx: end[0] - origin[0],
            dy: end[1] - origin[1],
        }
    }

    // Pixel centres and corners use doubled screen numerators to avoid division.
    fn at(&self, sample: [i64; 2]) -> i128 {
        i128::from(self.dx) * i128::from(sample[1] - 2 * self.origin[1])
            - i128::from(self.dy) * i128::from(sample[0] - 2 * self.origin[0])
    }
}
