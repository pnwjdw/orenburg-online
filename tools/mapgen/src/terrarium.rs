//! Terrarium height tiles on the level-12 EPSG:3857 pixel grid.

use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::fmt;
use std::io::{self, Cursor};

/// Number of source pixels along one tile edge.
pub const TILE_SIZE: u32 = 256;
/// Fixed Orenburg source zoom.
pub const ZOOM: u8 = 12;
/// Maximum tiles in one source batch.
pub const MAX_TILES: usize = 100;
/// Maximum compressed length of a single PNG.
pub const MAX_PNG_BYTES: usize = 256 * 1024;

const TILES_PER_AXIS: u32 = 1 << ZOOM;
const PIXELS_PER_AXIS: u32 = TILES_PER_AXIS * TILE_SIZE;
const TILE_EDGE: usize = TILE_SIZE as usize;
const RGB_BYTES: usize = TILE_EDGE * TILE_EDGE * 3;
const MAX_LATITUDE: f64 = 85.051_128_779_806_6;

/// A single unsigned RGB8 Terrarium raster.
pub struct TerrariumTile {
    rgb: Box<[u8]>,
}

impl TerrariumTile {
    /// Decode a 256 by 256 RGB8 PNG containing one Terrarium tile.
    pub fn decode_png(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_PNG_BYTES {
            return Err(invalid_png("Terrarium PNG exceeds 256 KiB"));
        }
        let compressed = image_payload(bytes)?;
        let mut options = png::DecodeOptions::default();
        options.set_ignore_adler32(false);
        options.set_skip_ancillary_crc_failures(false);
        options.set_ignore_text_chunk(true);
        options.set_ignore_iccp_chunk(true);
        let mut decoder = png::Decoder::new_with_options(Cursor::new(bytes), options);
        decoder.set_limits(png::Limits {
            bytes: MAX_PNG_BYTES,
        });
        let header = decoder.read_header_info().map_err(decode_error)?;
        if header.width != TILE_SIZE
            || header.height != TILE_SIZE
            || header.color_type != png::ColorType::Rgb
            || header.bit_depth != png::BitDepth::Eight
        {
            return Err(invalid_png("Terrarium PNG must be 256×256 RGB8"));
        }
        validate_image_stream(&compressed, header.interlaced)?;
        let mut reader = decoder.read_info().map_err(decode_error)?;
        let mut rgb = vec![0; RGB_BYTES].into_boxed_slice();
        let frame = reader.next_frame(&mut rgb).map_err(decode_error)?;
        if frame.buffer_size() != rgb.len() {
            return Err(invalid_png("Terrarium PNG has an incomplete frame"));
        }
        reader.finish().map_err(decode_error)?;
        Ok(Self { rgb })
    }

    /// Exact elevation at the center of a source pixel, in metres.
    ///
    /// Missing pixels and indices outside this tile have no elevation.
    pub fn elevation_m(&self, column: u32, row: u32) -> Option<f64> {
        if column >= TILE_SIZE || row >= TILE_SIZE {
            return None;
        }
        let offset = (row as usize * TILE_EDGE + column as usize) * 3;
        let [r, g, b] = self.rgb.get(offset..offset + 3)? else {
            return None;
        };
        if *r == 0 {
            return None;
        }
        let units = (i32::from(*r) << 16) + (i32::from(*g) << 8) + i32::from(*b) - 8_388_608;
        Some(f64::from(units) / 256.0)
    }
}

// The PNG decoder checks CRCs and supplies pixels. Walk the framing separately
// because it also accepts APNG and stops at the first IEND.
fn image_payload(bytes: &[u8]) -> io::Result<Vec<u8>> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    let mut input = bytes
        .strip_prefix(SIGNATURE)
        .ok_or_else(|| invalid_png("missing PNG signature"))?;
    let mut compressed = Vec::new();
    while let Some((length, chunk)) = input.split_first_chunk::<4>() {
        let (kind, chunk) = chunk
            .split_first_chunk::<4>()
            .ok_or_else(|| invalid_png("truncated PNG chunk type"))?;
        let size = usize::try_from(u32::from_be_bytes(*length))
            .map_err(|_| invalid_png("invalid PNG chunk length"))?;
        let (data, tail) = chunk
            .split_at_checked(size)
            .ok_or_else(|| invalid_png("truncated PNG chunk body"))?;
        let (_, rest) = tail
            .split_at_checked(4)
            .ok_or_else(|| invalid_png("truncated PNG chunk checksum"))?;
        match kind {
            b"acTL" | b"fcTL" | b"fdAT" => {
                return Err(invalid_png("animated PNG is not a Terrarium tile"));
            }
            b"IDAT" => compressed.extend_from_slice(data),
            b"IEND" if data.is_empty() && rest.is_empty() && !compressed.is_empty() => {
                return Ok(compressed);
            }
            b"IEND" => return Err(invalid_png("invalid PNG IEND or trailing bytes")),
            _ => {}
        }
        input = rest;
    }
    Err(invalid_png("missing PNG IEND"))
}

// png's permissive zlib reader can ignore excess bytes after a valid stream.
// Check that the same bounded stream ends exactly after the expected scanlines.
fn validate_image_stream(compressed: &[u8], interlaced: bool) -> io::Result<()> {
    // Adam7 writes one filter byte per nonempty line in each of its seven passes.
    let filter_bytes = if interlaced { 480 } else { TILE_EDGE };
    let expected = RGB_BYTES + filter_bytes;
    let mut scratch = vec![0; expected + 1];
    let mut zlib = flate2::Decompress::new(true);
    let status = zlib
        .decompress(compressed, &mut scratch, flate2::FlushDecompress::Finish)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if status != flate2::Status::StreamEnd
        || zlib.total_in() != compressed.len() as u64
        || zlib.total_out() != expected as u64
    {
        return Err(invalid_png(
            "invalid Terrarium PNG zlib length or terminator",
        ));
    }
    Ok(())
}

fn invalid_png(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

fn decode_error(error: png::DecodingError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

/// Why a requested elevation cannot be interpolated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleError {
    /// The input is invalid or the interpolation would leave Web Mercator.
    OutsideMatrix,
    /// A required source tile is not loaded.
    MissingTile {
        /// Tile column, from the western edge.
        x: u32,
        /// Tile row, from the northern edge.
        y: u32,
    },
    /// A required source pixel marks a gap in the data.
    NoData {
        /// Global pixel column, from the western edge.
        x: u32,
        /// Global pixel row, from the northern edge.
        y: u32,
    },
}

impl fmt::Display for SampleError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::OutsideMatrix => write!(output, "Terrarium coordinate outside the matrix"),
            Self::MissingTile { x, y } => write!(output, "missing Terrarium tile {ZOOM}/{x}/{y}"),
            Self::NoData { x, y } => write!(output, "missing Terrarium data at pixel ({x}, {y})"),
        }
    }
}

impl std::error::Error for SampleError {}

/// Convert WGS84 latitude and longitude in degrees to continuous pixel indices.
///
/// Whole indices are source-pixel centers, and rows increase southward.
pub fn geographic_pixel(latitude: f64, longitude: f64) -> Result<[f64; 2], SampleError> {
    if !(-MAX_LATITUDE..=MAX_LATITUDE).contains(&latitude) || !(-180.0..=180.0).contains(&longitude)
    {
        return Err(SampleError::OutsideMatrix);
    }
    let span = f64::from(PIXELS_PER_AXIS);
    let x = (longitude / 360.0 + 0.5) * span;
    let y = (0.5 - latitude.to_radians().tan().asinh() / (2.0 * PI)) * span;
    // A tile edge is half a pixel from either neighboring texel center.
    Ok([x - 0.5, y - 0.5])
}

/// In-memory source batch for interpolation over the common Terrarium grid.
#[derive(Default)]
pub struct TerrariumAtlas {
    tiles: BTreeMap<(u32, u32), TerrariumTile>,
}

impl TerrariumAtlas {
    /// Insert one pre-verified tile at its XYZ address.
    pub fn insert(&mut self, x: u32, y: u32, tile: TerrariumTile) -> io::Result<()> {
        if x >= TILES_PER_AXIS || y >= TILES_PER_AXIS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Terrarium tile outside the matrix",
            ));
        }
        if self.tiles.contains_key(&(x, y)) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "duplicate Terrarium tile",
            ));
        }
        if self.tiles.len() >= MAX_TILES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Terrarium batch exceeds 100 tiles",
            ));
        }
        self.tiles.insert((x, y), tile);
        Ok(())
    }

    /// Sample latitude and longitude in WGS84 degrees, producing metres.
    pub fn sample_geographic(&self, latitude: f64, longitude: f64) -> Result<f64, SampleError> {
        let [x, y] = geographic_pixel(latitude, longitude)?;
        self.sample_pixel(x, y)
    }

    /// Bilinearly sample continuous, global level-12 pixel indices.
    pub fn sample_pixel(&self, x: f64, y: f64) -> Result<f64, SampleError> {
        let indexes = 0.0..f64::from(PIXELS_PER_AXIS - 1);
        if !indexes.contains(&x) || !indexes.contains(&y) {
            return Err(SampleError::OutsideMatrix);
        }
        let left = x.floor() as u32;
        let top = y.floor() as u32;
        let right = left + 1;
        let bottom = top + 1;
        let horizontal = x - f64::from(left);
        let vertical = y - f64::from(top);
        let upper = lerp(self.pixel(left, top)?, self.pixel(right, top)?, horizontal);
        let lower = lerp(
            self.pixel(left, bottom)?,
            self.pixel(right, bottom)?,
            horizontal,
        );
        Ok(lerp(upper, lower, vertical))
    }

    fn pixel(&self, x: u32, y: u32) -> Result<f64, SampleError> {
        let tile_x = x / TILE_SIZE;
        let tile_y = y / TILE_SIZE;
        let tile = self
            .tiles
            .get(&(tile_x, tile_y))
            .ok_or(SampleError::MissingTile {
                x: tile_x,
                y: tile_y,
            })?;
        tile.elevation_m(x % TILE_SIZE, y % TILE_SIZE)
            .ok_or(SampleError::NoData { x, y })
    }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}
