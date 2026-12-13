//! Conservative one-texel UV filter footprint of the two pinned SWAT van side charts.
const WIDTH: usize = 2048;
const HEIGHT: usize = 1024;
const SIDES: &[u8; WIDTH * HEIGHT / 8] = include_bytes!("swatvan-side-stencil.bin");

pub(super) fn coverage(x: usize, y: usize, [red, green, blue]: [f32; 3]) -> f32 {
    if x >= WIDTH || y >= HEIGHT {
        return 0.0;
    }
    let index = y * WIDTH + x;
    if SIDES[index / 8] & (1 << (index % 8)) == 0 {
        return 0.0;
    }
    let olive = ((red.min(green) - blue - 3.0) / 7.0).clamp(0.0, 1.0);
    let saturation = ((18.0 - (red - green).abs()) / 8.0).clamp(0.0, 1.0);
    let light = ((red.max(green) - 30.0) / 19.0).clamp(0.0, 1.0);
    olive * saturation * light
}
