//! Original Bandito nose and sill UVs that no other surface can sample.
const WIDTH: usize = 1024;
const SHELL: &[u8; WIDTH * WIDTH / 8] = include_bytes!("bandito-shell-stencil.bin");

pub(super) fn pigment(x: usize, y: usize, [red, green, blue]: [f32; 3]) -> (f32, f32) {
    if x >= WIDTH || y >= WIDTH {
        return (0.0, 0.0);
    }
    let index = y * WIDTH + x;
    if SHELL[index / 8] & (1 << (index % 8)) == 0 {
        return (0.0, 0.0);
    }
    let high = red.max(green).max(blue);
    let low = red.min(green).min(blue);
    // Preserve the original warm mud and colored flecks on the dark panels.
    let warm_grit = ((red - blue - 15.0) / 14.0).clamp(0.0, 1.0);
    let saturation = ((high - low - 28.0) / 14.0).clamp(0.0, 1.0);
    let enamel = (1.0 - warm_grit.max(saturation)) * 0.94;
    (enamel, 0.55 * high + 0.45 * low)
}
