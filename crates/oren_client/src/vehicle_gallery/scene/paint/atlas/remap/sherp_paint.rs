pub(super) const CHART: [usize; 4] = [8, 463, 465, 608];
pub(super) const SOURCE_STENCIL: &[u8] = include_bytes!("sherp-stencil.bin");

// Exact stock rear body shell, excluding the two original safety strips.
pub(super) fn contains(x: usize, y: usize) -> bool {
    let [left, top, right, bottom] = CHART;
    if !(left..right).contains(&x) || !(top..bottom).contains(&y) {
        return false;
    }
    let bit = (y - top) * (right - left) + x - left;
    SOURCE_STENCIL[bit / 8] & (1 << (bit % 8)) != 0
}
