//! Measurements inside a prop use its full authored extents: X and Z in
//! [-0.5, 0.5], Y from ground (0) to top (1). Normals are built in metres.
use super::{Kind, Shape};
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
};

mod cargo;
mod street;

type Rgb = [u8; 3];
type Point = [f32; 3];
const IRON: Rgb = [52, 65, 63];
const DARK: Rgb = [36, 40, 40];
const STEEL: Rgb = [167, 162, 143];

#[derive(Default)]
struct Draft {
    size: Vec3,
    vertices: Vec<Point>,
    normals: Vec<Point>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
}

pub(super) fn mesh(shape: Shape) -> Mesh {
    let mut draft = Draft {
        size: Vec3::from_array(shape.size),
        ..default()
    };
    match shape.kind {
        Kind::Box => cargo::carton(&mut draft),
        Kind::Bag => cargo::bag(&mut draft),
        Kind::Can => cargo::can(&mut draft),
        Kind::Bench => street::bench(&mut draft),
        Kind::Barrier => street::barrier(&mut draft, shape.broken),
        Kind::Gate => street::gate(&mut draft, shape.broken, shape.locked),
        Kind::Bin => street::bin(&mut draft, shape.broken),
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, draft.vertices)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, draft.normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, draft.colors);
    mesh.insert_indices(Indices::U32(draft.indices));
    mesh
}

impl Draft {
    fn face<const N: usize>(&mut self, corners: [Vec3; N], [r, g, b]: Rgb) {
        let points = corners.map(|v| (v - Vec3::Y * 0.5) * self.size);
        let normal = (points[1] - points[0])
            .cross(points[2] - points[0])
            .normalize();
        let base = self.vertices.len() as u32;
        self.vertices.extend(points.map(|v| v.to_array()));
        self.normals.extend([normal.to_array(); N]);
        let tint = Color::srgb_u8(r, g, b).to_linear().to_f32_array();
        self.colors.extend([tint; N]);
        for i in 1..N as u32 - 1 {
            self.indices.extend([base, base + i, base + i + 1]);
        }
    }

    fn block(&mut self, at: Point, size: Point, color: Rgb) {
        self.oriented(
            Vec3::from_array(at),
            Vec3::from_array(size),
            Quat::IDENTITY,
            color,
        );
    }

    fn oriented(&mut self, center: Vec3, size: Vec3, turn: Quat, color: Rgb) {
        let [x, y, z] = [Vec3::X, Vec3::Y, Vec3::Z].map(|v| turn * (v * size * 0.5));
        for (normal, u, v) in [(x, y, z), (y, z, x), (z, x, y)] {
            for side in [-1., 1.] {
                let at = center + normal * side;
                let a = u * side;
                self.face([at - a - v, at + a - v, at + a + v, at - a + v], color);
            }
        }
    }

    /// Braces, straps and legs. The local Y axis follows the two end points.
    fn beam(&mut self, from: Point, to: Point, width: f32, depth: f32, color: Rgb) {
        let a = Vec3::from_array(from);
        let b = Vec3::from_array(to);
        let axis = b - a;
        self.oriented(
            (a + b) * 0.5,
            Vec3::new(width, axis.length(), depth),
            Quat::from_rotation_arc(Vec3::Y, axis.normalize()),
            color,
        );
    }

    fn band<const N: usize>(&mut self, low: [Vec3; N], high: [Vec3; N], color: Rgb) {
        for i in 0..N {
            let j = (i + 1) % N;
            self.face([low[i], low[j], high[j], high[i]], color);
        }
    }

    fn solid<const N: usize>(&mut self, mut low: [Vec3; N], high: [Vec3; N], color: Rgb) {
        self.band(low, high, color);
        low.reverse();
        self.face(low, color);
        self.face(high, color);
    }

    fn cylinder(&mut self, center: Point, radii: [f32; 2], height: f32, color: Rgb) {
        let [x, y, z] = center;
        let cap = |h| ring([x, h, z], radii);
        self.solid(cap(y - height * 0.5), cap(y + height * 0.5), color);
    }
}

fn ring([x, y, z]: Point, [rx, rz]: [f32; 2]) -> [Vec3; 12] {
    std::array::from_fn(|i| {
        let (s, c) = (i as f32 * std::f32::consts::TAU / 12.).sin_cos();
        Vec3::new(x + rx * c, y, z - rz * s)
    })
}

/// Eight point horizontal section, with a bevel instead of sharp corners.
fn section([x, y, z]: Point, [rx, rz]: [f32; 2], d: f32) -> [Vec3; 8] {
    [
        [-rx, -rz + d],
        [-rx, rz - d],
        [-rx + d, rz],
        [rx - d, rz],
        [rx, rz - d],
        [rx, -rz + d],
        [rx - d, -rz],
        [-rx + d, -rz],
    ]
    .map(|[dx, dz]| Vec3::new(x + dx, y, z + dz))
}
