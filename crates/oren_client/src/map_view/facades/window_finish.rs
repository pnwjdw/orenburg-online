//! Small, opaque procedural window maps for the full façade-panel UV rectangle.
#![forbid(unsafe_code)]

/// Width and height of each tightly packed RGBA8 layer.
pub const SIZE: u32 = 32;

const SIDE: u8 = SIZE as u8;
const LAST: u8 = SIDE - 1;
const TEXEL_BYTES: usize = 4;
const PIXELS: usize = SIDE as usize * SIDE as usize;
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// Generic window finish with a matching, independently controlled emissive map.
pub struct WindowMaps {
    /// Opaque sRGB base color. Rows follow increasing panel V, starting at the sill.
    pub base_color_srgba: Vec<u8>,
    /// Linear RGB mask. The frame and a one-texel glass margin have zero emission.
    pub emissive_mask_rgba: Vec<u8>,
    /// Linear PBR finish. Green is roughness. Blue stays zero for the opaque dielectric.
    pub roughness_rgba: Vec<u8>,
}

fn frame(u: u8, edge: u8) -> Option<[u8; 4]> {
    match edge {
        0 => Some([25, 29, 32, 255]),
        1 => Some([62, 67, 71, 255]),
        2..=3 => Some([43, 48, 52, 255]),
        _ if u == 15 => Some([64, 69, 73, 255]),
        _ if u == 16 => Some([35, 41, 45, 255]),
        _ => None,
    }
}

fn glass(u: u8, v: u8) -> [u8; 4] {
    // A soft oblique sky band over the darker lower glass, in sRGB bytes.
    let reflected = 19_u8.saturating_sub((u + 2 * v).abs_diff(60));
    [
        23 + v / 2 + reflected / 3,
        41 + v + reflected / 2,
        57 + v + reflected,
        255,
    ]
}

fn fill_light(u: u8, v: u8, edge: u8) -> [u8; 4] {
    if edge <= 4 || (14..=17).contains(&u) {
        return BLACK;
    }
    let pane = if u < 15 { 8 } else { 23 };
    let falloff = u.abs_diff(pane) + v.abs_diff(17);
    let strength = 190_u8.saturating_sub(4 * falloff);
    [strength, strength, strength, 255]
}

/// Generate the 32×32 layers. The glass is opaque even where the mask is black.
pub fn window_maps() -> WindowMaps {
    let mut base = Vec::with_capacity(PIXELS * TEXEL_BYTES);
    let mut mask = Vec::with_capacity(PIXELS * TEXEL_BYTES);
    let mut roughness = Vec::with_capacity(PIXELS * TEXEL_BYTES);
    for v in 0..SIDE {
        for u in 0..SIDE {
            let edge = u.min(v).min(LAST - u).min(LAST - v);
            let frame = frame(u, edge);
            base.extend_from_slice(&frame.unwrap_or_else(|| glass(u, v)));
            // Retain the original 0.36 glass finish, with a rougher painted frame.
            let rough = if frame.is_some() { 166 } else { 92 };
            roughness.extend_from_slice(&[0, rough, 0, 255]);
            mask.extend_from_slice(&fill_light(u, v, edge));
        }
    }
    WindowMaps {
        base_color_srgba: base,
        emissive_mask_rgba: mask,
        roughness_rgba: roughness,
    }
}
