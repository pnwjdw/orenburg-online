// Source pixel stencil for chassis.png dcc2d9be… of quadwinter.
// Domains are left leaf, right leaf, four hollow diamonds, and snow decal.
pub(super) const MARK_BOUNDS: [[usize; 4]; 4] = [
    [190, 76, 280, 184],
    [561, 76, 654, 184],
    [311, 89, 534, 173],
    [902, 125, 1151, 409],
];

pub(super) const SOURCE_STENCIL: &[u8] = include_bytes!("quadwinter-stencil.bin");

pub(super) fn protected(x: usize, y: usize) -> bool {
    let mut start = 0;
    for [x0, y0, x1, y1] in MARK_BOUNDS {
        let width = x1 - x0;
        if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
            let bit = (y - y0) * width + x - x0;
            return SOURCE_STENCIL[start + bit / 8] & (1 << (bit % 8)) != 0;
        }
        start += (width * (y1 - y0)).div_ceil(8);
    }
    false
}
