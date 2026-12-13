//! Original application icon encoded from deterministic shared pixel coordinates.

const SIZES: [usize; 5] = [16, 32, 48, 64, 256];

pub(super) fn encode() -> Vec<u8> {
    const HEADER_BYTES: usize = 6 + 16 * SIZES.len();
    let mut head = Vec::from([0, 0, 1, 0, 5, 0]);
    let mut body = Vec::new();
    for size in SIZES {
        let start = body.len();
        image(&mut body, size);
        let bytes = body.len() - start;
        let dim = u8::try_from(size).unwrap_or(0);
        head.extend([dim, dim, 0, 0, 1, 0, 32, 0]);
        head.extend((bytes as u32).to_le_bytes());
        head.extend(((HEADER_BYTES + start) as u32).to_le_bytes());
    }
    head.extend(body);
    head
}

fn image(output: &mut Vec<u8>, size: usize) {
    let mask_stride = size.div_ceil(32) * 4;
    let mut mask = vec![0_u8; mask_stride * size];
    // BITMAPINFOHEADER followed by a bottom-up 32-bit BGRA image, then
    // the 1-bit AND mask. ICO DIB height includes both planes.
    output.extend(40_u32.to_le_bytes());
    output.extend((size as u32).to_le_bytes());
    output.extend(((size * 2) as u32).to_le_bytes());
    output.extend([1, 0, 32, 0]);
    output.extend([0; 24]);
    for y in 0..size {
        for x in 0..size {
            let [red, green, blue, alpha] = colour(x * 64 / size, (size - 1 - y) * 64 / size);
            output.extend([blue, green, red, alpha]);
            if alpha == 0 {
                mask[y * mask_stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    output.extend(mask);
}

fn colour(x: usize, y: usize) -> [u8; 4] {
    let rounded_corner = x.abs_diff(x.clamp(10, 53)).pow(2) + y.abs_diff(y.clamp(10, 53)).pow(2);
    let ring = x.abs_diff(31).pow(2) + y.abs_diff(31).pow(2);
    if rounded_corner > 100 {
        [0; 4]
    } else if (15 * 15..=22 * 22).contains(&ring) {
        if y >= 35 {
            [102, 226, 220, 255]
        } else {
            [244, 252, 255, 255]
        }
    } else if y > 41 && y <= 47 {
        [19, 91, 119, 255]
    } else {
        [12, 41, 63, 255]
    }
}
