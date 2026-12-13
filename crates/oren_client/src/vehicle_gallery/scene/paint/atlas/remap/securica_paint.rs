use std::cmp::Ordering;

const WIDTH: usize = 2048;
const ROW_TABLE_BYTES: usize = (WIDTH + 1) * 2;
pub(super) const SOURCE_STENCIL: &[u8] = include_bytes!("securica-stencil.bin");

// Source exterior spans from the pinned remap.png and indexed UVs. Preserve
// the printed graphics and every atlas texel reached by the shared exhaust.
pub(super) fn contains(x: usize, y: usize) -> bool {
    if x >= WIDTH || y >= WIDTH {
        return false;
    }
    let word = |offset| {
        usize::from(u16::from_le_bytes([
            SOURCE_STENCIL[offset],
            SOURCE_STENCIL[offset + 1],
        ]))
    };
    let start = ROW_TABLE_BYTES + word(y * 2) * 4;
    let end = ROW_TABLE_BYTES + word((y + 1) * 2) * 4;
    SOURCE_STENCIL[start..end]
        .as_chunks::<4>()
        .0
        .binary_search_by(|&[a, b, c, d]| {
            let left = usize::from(u16::from_le_bytes([a, b]));
            let right = usize::from(u16::from_le_bytes([c, d]));
            if x < left {
                Ordering::Greater
            } else if x >= right {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}
