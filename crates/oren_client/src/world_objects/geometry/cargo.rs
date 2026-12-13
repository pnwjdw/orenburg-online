use super::*;

pub(super) fn carton(m: &mut Draft) {
    let kraft = [180, 130, 77];
    let flap = [197, 149, 94];
    let tape = [156, 108, 61];
    let ink = [71, 52, 33];
    m.solid(
        section([0., 0., 0.], [0.498, 0.49], 0.012),
        section([0., 0.98, 0.], [0.498, 0.49], 0.012),
        kraft,
    );
    for sign in [-1., 1.] {
        m.block([sign * 0.25, 0.985, 0.], [0.496, 0.018, 0.98], flap);
        m.block([0., 0.87, sign * 0.493], [0.128, 0.25, 0.007], tape);
        m.block([0., 0.075, sign * 0.493], [0.128, 0.15, 0.007], tape);
        // A paper consignment label, printed bars and two "this way up" marks.
        m.block(
            [0.24, 0.60, sign * 0.493],
            [0.31, 0.32, 0.006],
            [232, 218, 184],
        );
        for (i, width) in [
            0.009, 0.014, 0.006, 0.021, 0.011, 0.016, 0.007, 0.009, 0.018,
        ]
        .into_iter()
        .enumerate()
        {
            m.block(
                [0.136 + i as f32 * 0.026, 0.54, sign * 0.498],
                [width, 0.129, 0.004],
                ink,
            );
        }
        for (row, width) in [(0.69, 0.21), (0.65, 0.14)] {
            m.block(
                [0.13 + width * 0.5, row, sign * 0.498],
                [width, 0.014, 0.004],
                ink,
            );
        }
        for x in [-0.36, -0.23] {
            m.block([x, 0.32, sign * 0.494], [0.021, 0.18, 0.006], ink);
            for dx in [-0.038, 0.038] {
                m.beam(
                    [x + dx, 0.375, sign * 0.494],
                    [x, 0.435, sign * 0.494],
                    0.018,
                    0.006,
                    ink,
                );
            }
        }
        m.block([-0.295, 0.207, sign * 0.494], [0.24, 0.018, 0.006], ink);
    }
    m.block([0., 0.996, 0.], [0.128, 0.004, 0.987], tape);
    m.block([0., 0.999, 0.], [0.006, 0.002, 0.98], [121, 82, 47]);
}

pub(super) fn bag(m: &mut Draft) {
    let canvas = [98, 112, 78];
    let piping = [59, 70, 53];
    let leather = [109, 65, 38];
    let webbing = [160, 112, 67];
    let base = section([0., 0., 0.], [0.427, 0.385], 0.114);
    let edge = section([0., 0.078, 0.], [0.485, 0.45], 0.133);
    let side = section([0., 0.468, 0.], [0.5, 0.46], 0.145);
    let slope = section([0., 0.633, 0.], [0.469, 0.32], 0.133);
    let top = section([0., 0.704, 0.], [0.42, 0.11], 0.06);
    m.solid(base, edge, piping);
    m.band(edge, side, canvas);
    m.band(side, slope, [110, 122, 89]);
    m.band(slope, top, canvas);
    m.face(top, canvas);
    m.block([0., 0.71, 0.], [0.805, 0.019, 0.044], DARK);
    m.block([0.322, 0.721, 0.], [0.10, 0.019, 0.036], STEEL);
    for sign in [-1., 1.] {
        let z = sign * 0.464;
        // Sewn pocket, flap and a small brass clasp on each side.
        m.block([0., 0.279, z], [0.323, 0.269, 0.046], piping);
        m.block(
            [0., 0.375, sign * 0.484],
            [0.32, 0.109, 0.026],
            [116, 129, 91],
        );
        m.block(
            [0., 0.33, sign * 0.494],
            [0.047, 0.082, 0.012],
            [188, 145, 78],
        );
        for x in [-0.246, 0.246] {
            m.block([x, 0.281, sign * 0.46], [0.064, 0.50, 0.041], leather);
            m.block([x, 0.305, sign * 0.483], [0.041, 0.426, 0.009], webbing);
            m.block([x, 0.528, sign * 0.44], [0.079, 0.071, 0.047], STEEL);
            m.beam(
                [x, 0.54, sign * 0.44],
                [x * 0.75, 0.927, sign * 0.145],
                0.058,
                0.049,
                leather,
            );
        }
        m.block([0., 0.929, sign * 0.145], [0.41, 0.08, 0.095], leather);
    }
    m.block([0., 0.938, 0.], [0.218, 0.124, 0.355], webbing);
}

pub(super) fn can(m: &mut Draft) {
    let plastic = [53, 119, 125];
    let rib = [74, 145, 145];
    let foot = section([0., 0., 0.], [0.463, 0.405], 0.083);
    let base = section([0., 0.048, 0.], [0.5, 0.457], 0.102);
    let sides = section([0., 0.679, 0.], [0.5, 0.457], 0.102);
    let shoulder = section([0., 0.776, 0.], [0.411, 0.397], 0.094);
    m.solid(foot, base, [46, 97, 102]);
    m.band(base, sides, plastic);
    m.band(sides, shoulder, rib);
    m.face(shoulder, plastic);
    for sign in [-1., 1.] {
        let z = sign * 0.471;
        for y in [0.113, 0.649] {
            m.block([0., y, z], [0.763, 0.031, 0.056], rib);
        }
        for s in [-1., 1.] {
            m.beam(
                [-s * 0.331, 0.158, z],
                [s * 0.331, 0.595, z],
                0.048,
                0.05,
                rib,
            );
        }
        m.beam(
            [sign * 0.267, 0.765, 0.],
            [sign * 0.197, 0.96, 0.],
            0.09,
            0.177,
            plastic,
        );
    }
    m.block([0., 0.953, 0.], [0.45, 0.094, 0.196], rib);
    // Contrasting threaded cap and a separate sealing ring.
    for (height, r, thickness, color) in [
        (0.798, 0.086, 0.058, plastic),
        (0.828, 0.098, 0.018, DARK),
        (0.867, 0.105, 0.063, [190, 70, 43]),
        (0.902, 0.081, 0.01, [227, 97, 55]),
    ] {
        m.cylinder([-0.342, height, 0.125], [r, r * 1.72], thickness, color);
    }
}
