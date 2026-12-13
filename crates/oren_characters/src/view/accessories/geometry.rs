use super::*;
use bevy::{
    asset::RenderAssetUsages,
    mesh::{Indices, PrimitiveTopology},
};
use std::f32::consts::TAU;

/// Original generated triangle data. An exporter can write these same arrays;
/// runtime construction and export must not maintain different shape generators.
#[derive(Clone, Debug, Default)]
pub struct AccessoryGeometry {
    /// Head-local positions in metres.
    pub positions: Vec<[f32; 3]>,
    /// Finite outward unit normals in Head-local coordinates.
    pub normals: Vec<[f32; 3]>,
    /// Dimensionless UVs (the material needs no texture).
    pub uv: Vec<[f32; 2]>,
    /// Triangle-list indices.
    pub indices: Vec<u32>,
}

impl AccessoryGeometry {
    /// Validate bounded, nondegenerate triangle data before rendering/export.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.positions.is_empty()
            || self.positions.len() > 10_000
            || self.positions.len() != self.normals.len()
            || self.positions.len() != self.uv.len()
            || self.indices.is_empty()
            || !self.indices.len().is_multiple_of(3)
            || self.indices.len() > 60_000
        {
            return Err("invalid accessory array lengths");
        }
        for ((p, n), uv) in self.positions.iter().zip(&self.normals).zip(&self.uv) {
            if !Vec3::from_array(*p).is_finite()
                || !Vec3::from_array(*n).is_finite()
                || (Vec3::from_array(*n).length_squared() - 1.0).abs() > 1e-4
                || !Vec2::from_array(*uv).is_finite()
            {
                return Err("invalid accessory vertex");
            }
        }
        for t in self.indices.as_chunks::<3>().0 {
            let mut p = [Vec3::ZERO; 3];
            for (point, index) in p.iter_mut().zip(t) {
                *point = Vec3::from_array(
                    *self
                        .positions
                        .get(*index as usize)
                        .ok_or("accessory index out of bounds")?,
                );
            }
            if (p[1] - p[0]).cross(p[2] - p[0]).length_squared() < 1e-20 {
                return Err("degenerate accessory triangle");
            }
        }
        Ok(())
    }

    /// Bevy mesh with CPU data retained for export and independent tests.
    pub fn mesh(&self) -> Result<Mesh, &'static str> {
        self.validate()?;
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::all());
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, self.positions.clone());
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals.clone());
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.uv.clone());
        mesh.insert_indices(Indices::U32(self.indices.clone()));
        Ok(mesh)
    }

    fn vertex(&mut self, p: Vec3, n: Vec3, uv: Vec2) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push(p.to_array());
        self.normals.push(n.to_array());
        self.uv.push(uv.to_array());
        index
    }

    fn tube(&mut self, path: &[Vec3], radius: f32, closed: bool) {
        const SIDES: usize = 10;
        let base = self.positions.len() as u32;
        let mut previous_axis: Option<Vec3> = None;
        for (i, point) in path.iter().enumerate() {
            let before = if i > 0 {
                path[i - 1]
            } else if closed {
                path[path.len() - 1]
            } else {
                *point
            };
            let after = if i + 1 < path.len() {
                path[i + 1]
            } else if closed {
                path[0]
            } else {
                *point
            };
            let tangent = (after - before).normalize();
            let helper = if tangent.dot(Vec3::Z).abs() < 0.9 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            let projected = previous_axis.map(|axis| axis - tangent * axis.dot(tangent));
            let a = if !closed && projected.is_some_and(|p| p.length_squared() > 1e-8) {
                projected.unwrap_or(Vec3::ZERO).normalize()
            } else {
                tangent.cross(helper).normalize()
            };
            previous_axis = Some(a);
            let b = tangent.cross(a);
            for j in 0..SIDES {
                let angle = TAU * j as f32 / SIDES as f32;
                let n = a * angle.cos() + b * angle.sin();
                self.vertex(
                    *point + n * radius,
                    n,
                    Vec2::new(i as f32 / path.len() as f32, j as f32 / SIDES as f32),
                );
            }
        }
        let segments = if closed { path.len() } else { path.len() - 1 };
        for i in 0..segments {
            for j in 0..SIDES {
                let a = base + (i * SIDES + j) as u32;
                let b = base + (i * SIDES + (j + 1) % SIDES) as u32;
                let c = base + (((i + 1) % path.len()) * SIDES + j) as u32;
                let d = base + (((i + 1) % path.len()) * SIDES + (j + 1) % SIDES) as u32;
                self.indices.extend_from_slice(&[a, b, c, b, d, c]);
            }
        }
        if !closed {
            for end in [0, path.len() - 1] {
                let n = if end == 0 {
                    (path[0] - path[1]).normalize()
                } else {
                    (path[end] - path[end - 1]).normalize()
                };
                let centre = self.vertex(path[end], n, Vec2::splat(0.5));
                let mut ring = [0; SIDES];
                for (j, index) in ring.iter_mut().enumerate() {
                    let p = Vec3::from_array(self.positions[base as usize + end * SIDES + j]);
                    *index = self.vertex(p, n, Vec2::ZERO);
                }
                for j in 0..SIDES {
                    let a = ring[j];
                    let b = ring[(j + 1) % SIDES];
                    if end == 0 {
                        self.indices.extend_from_slice(&[centre, b, a]);
                    } else {
                        self.indices.extend_from_slice(&[centre, a, b]);
                    }
                }
            }
        }
    }
}

impl EyewearFit {
    /// Two oval rims, a raised bridge and two fitted side arms. All are original
    /// parametric geometry, with a 1.6 mm tube radius and no logos/textures/lenses.
    pub fn geometry(&self) -> Result<AccessoryGeometry, &'static str> {
        self.validate()?;
        let mut out = AccessoryGeometry::default();
        let z = self.front_z_m;
        let r = self.lens_radius_m;
        for eye in self.eye_centres {
            let path: Vec<_> = (0..40)
                .map(|i| {
                    let a = TAU * i as f32 / 40.0;
                    Vec3::new(eye.x + r.x * a.cos(), eye.y + r.y * a.sin(), z)
                })
                .collect();
            out.tube(&path, 0.0016, true);
        }
        out.tube(&self.bridge_path_m, 0.0016, false);
        for path in &self.arm_paths_m {
            out.tube(path, 0.0016, false);
        }
        let normals = self.head_from_model.inverse().transpose();
        for (p, n) in out.positions.iter_mut().zip(&mut out.normals) {
            *p = self
                .head_from_model
                .transform_point3(Vec3::from_array(*p))
                .to_array();
            *n = normals
                .transform_vector3(Vec3::from_array(*n))
                .normalize()
                .to_array();
        }
        out.validate()?;
        Ok(out)
    }
}
