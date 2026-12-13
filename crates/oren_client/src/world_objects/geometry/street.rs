use super::*;

const WOOD: [Rgb; 4] = [[159, 89, 46], [185, 110, 57], [168, 93, 43], [194, 120, 62]];

pub(super) fn bench(m: &mut Draft) {
    // Exactly 0.51 of the overall height, matching Object::seat().
    for (i, color) in WOOD.into_iter().enumerate() {
        let z = -0.396 + i as f32 * 0.196;
        m.block([0., 0.483, z], [1., 0.054, 0.18], color);
        for side in [-1., 1.] {
            m.cylinder([side * 0.371, 0.511, z], [0.005, 0.014], 0.003, IRON);
        }
    }
    for (i, color) in WOOD[..3].iter().copied().enumerate() {
        let y = 0.668 + i as f32 * 0.135;
        let z = 0.286 + i as f32 * 0.042;
        m.oriented(
            Vec3::new(0., y, z),
            Vec3::new(1., 0.108, 0.061),
            Quat::from_rotation_x(0.30),
            color,
        );
    }
    for side in [-1., 1.] {
        let x = 0.371 * side;
        m.block([x, 0.429, -0.078], [0.041, 0.063, 0.823], IRON);
        for dir in [-1., 1.] {
            m.beam(
                [x, 0.036, -0.067 + 0.317 * dir],
                [x, 0.421, -0.067 + 0.245 * dir],
                0.036,
                0.084,
                IRON,
            );
            m.block(
                [x, 0.021, -0.067 + 0.317 * dir],
                [0.072, 0.042, 0.167],
                DARK,
            );
        }
        m.beam([x, 0.399, 0.281], [x, 0.97, 0.458], 0.034, 0.061, IRON);
        m.beam([x, 0.432, -0.359], [x, 0.693, -0.359], 0.029, 0.058, IRON);
        m.block([x, 0.688, -0.021], [0.033, 0.034, 0.707], IRON);
        m.block([x, 0.711, -0.078], [0.052, 0.042, 0.65], WOOD[1]);
    }
    m.block([0., 0.258, -0.068], [0.758, 0.047, 0.084], IRON);
}

const WHITE: Rgb = [221, 213, 194];
const RED: Rgb = [189, 61, 40];

pub(super) fn barrier(m: &mut Draft, broken: bool) {
    for side in [-1., 1.] {
        let x = 0.402 * side;
        m.block([x, 0.044, 0.], [0.108, 0.088, 1.], DARK);
        let height = if broken { 0.219 } else { 0.869 };
        m.block([x, 0.062 + height * 0.5, 0.], [0.043, height, 0.277], WHITE);
        m.block([x, 0.078 + height, 0.], [0.046, 0.035, 0.297], RED);
    }
    if broken {
        m.beam(
            [-0.476, 0.295, 0.],
            [-0.037, 0.066, 0.116],
            0.124,
            0.244,
            WHITE,
        );
        m.beam(
            [0.023, 0.071, -0.095],
            [0.467, 0.288, 0.],
            0.131,
            0.219,
            RED,
        );
        m.beam(
            [-0.32, 0.052, -0.298],
            [0.282, 0.065, -0.298],
            0.09,
            0.147,
            WHITE,
        );
        return;
    }
    for y in [0.444, 0.794] {
        m.block([0., y, 0.], [1., 0.177, 0.355], WHITE);
        for sign in [-1., 1.] {
            for i in -3..=3 {
                let x = i as f32 * 0.135;
                let z = sign * 0.184;
                m.beam(
                    [x - 0.032, y - 0.073, z],
                    [x + 0.032, y + 0.073, z],
                    0.068,
                    0.018,
                    RED,
                );
            }
        }
    }
    for side in [-1., 1.] {
        m.cylinder(
            [side * 0.402, 0.974, 0.],
            [0.023, 0.124],
            0.052,
            [234, 146, 34],
        );
    }
}

pub(super) fn gate(m: &mut Draft, broken: bool, locked: bool) {
    let paint = [71, 116, 104];
    let faded = [95, 137, 123];
    m.block([-0.472, 0.50, 0.], [0.056, 1., 0.92], IRON);
    if broken {
        for (i, wood) in WOOD.into_iter().enumerate() {
            let z = -0.365 + i as f32 * 0.228;
            m.beam(
                [-0.424, 0.27 - i as f32 * 0.062, z],
                [0.388, 0.042, z],
                0.062,
                0.202,
                wood,
            );
        }
        m.beam(
            [-0.368, 0.038, -0.32],
            [0.267, 0.078, 0.30],
            0.052,
            0.232,
            paint,
        );
        return;
    }
    for y in [0.23, 0.779] {
        m.cylinder([-0.462, y, 0.], [0.036, 0.49], 0.149, STEEL);
        m.block([0.021, y, 0.168], [0.948, 0.075, 0.328], IRON);
    }
    m.beam(
        [-0.414, 0.235, 0.16],
        [0.444, 0.775, 0.16],
        0.045,
        0.282,
        IRON,
    );
    for i in 0..11 {
        let x = -0.397 + i as f32 * 0.085;
        let top = 0.893 + 0.106 * (1. - (i as f32 - 5.).abs() / 5.);
        m.block(
            [x, (top + 0.07) * 0.5, -0.117],
            [0.073, top - 0.07, 0.269],
            if i % 3 == 0 { faded } else { paint },
        );
        for y in [0.23, 0.779] {
            m.block([x, y, -0.268], [0.011, 0.013, 0.045], STEEL);
        }
    }
    m.block([0.471, 0.50, -0.031], [0.049, 0.92, 0.48], IRON);
    for sign in [-1., 1.] {
        m.block([0.398, 0.509, sign * 0.305], [0.063, 0.128, 0.141], IRON);
        m.block([0.377, 0.534, sign * 0.428], [0.112, 0.024, 0.115], STEEL);
        if locked {
            m.block(
                [0.395, 0.45, sign * 0.404],
                [0.048, 0.059, 0.178],
                [173, 112, 43],
            );
        }
    }
}

pub(super) fn bin(m: &mut Draft, broken: bool) {
    m.cylinder([0., 0.046, 0.], [0.389, 0.389], 0.092, IRON);
    if broken {
        m.cylinder([0., 0.108, 0.], [0.325, 0.342], 0.116, DARK);
        for i in 0..9 {
            let a = i as f32 * std::f32::consts::TAU / 9.;
            let radial = Quat::from_rotation_y(a);
            let lean = Quat::from_rotation_x(0.46 + (i % 3) as f32 * 0.26);
            m.oriented(
                radial * Vec3::new(0., 0.192, 0.33),
                Vec3::new(0.14, 0.32, 0.059),
                radial * lean,
                WOOD[i % 4],
            );
        }
        return;
    }
    m.cylinder([0., 0.504, 0.], [0.428, 0.428], 0.82, DARK);
    for i in 0..16 {
        let yaw = Quat::from_rotation_y(i as f32 * std::f32::consts::TAU / 16.);
        m.oriented(
            yaw * Vec3::new(0., 0.514, 0.446),
            Vec3::new(0.161, 0.765, 0.063),
            yaw,
            WOOD[i % 4],
        );
    }
    for h in [0.137, 0.875] {
        m.cylinder([0., h, 0.], [0.493, 0.493], 0.067, IRON);
    }
    let lip = ring([0., 1., 0.], [0.50, 0.50]);
    let inside = ring([0., 1., 0.], [0.387, 0.387]);
    let bottom = ring([0., 0.919, 0.], [0.382, 0.382]);
    m.band(ring([0., 0.91, 0.], [0.48, 0.48]), lip, IRON);
    m.band(lip, inside, [81, 94, 88]);
    m.band(inside, bottom, DARK);
    m.face(bottom, [17, 20, 20]);
}
