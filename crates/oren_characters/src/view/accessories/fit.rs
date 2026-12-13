use super::*;
mod contour;
mod native;
use crate::view::supplied::{self, NativeModel};
use bevy::{
    gltf::GltfMaterialName,
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
};

/// Measured fit in the prepared model's bind coordinates, with its exact Head
/// inverse bind. Sizes are metres; +Y is up and +Z is the prepared face forward.
#[derive(Clone, Debug)]
pub struct EyewearFit {
    /// Bone of this precise model instance; not an owner-wide name lookup.
    pub head: Entity,
    /// Measured left/right eye centres ordered by increasing model-space X.
    pub eye_centres: [Vec3; 2],
    /// Full head width near eye level, including the temples.
    pub head_width_m: f32,
    /// Common rim plane in front of the actual face inside the two rim bands.
    pub front_z_m: f32,
    /// Separate model-bind bridge profile over the actual upper nose surface.
    pub bridge_path_m: Vec<Vec3>,
    /// Outside arm X coordinates measured from the head, including clearance.
    pub arm_x_m: [f32; 2],
    /// Rearward end of the arms; derived from the sampled head depth.
    pub arm_end_z_m: f32,
    /// Model-bind temple centre lines, fitted outside the actual head surface.
    /// The first point joins its oval; subsequent points travel rearward.
    pub arm_paths_m: [Vec<Vec3>; 2],
    /// Oval half-width and half-height.
    pub lens_radius_m: Vec2,
    /// Exact model-bind to Head-local conversion; no repeated FK or owner transform.
    pub head_from_model: Mat4,
    /// Number of actual shaped body vertices used for fitting.
    pub sampled_body_vertices: usize,
    /// Number of actual shaped eye vertices used for fitting.
    pub sampled_eye_vertices: usize,
    pub(super) shutter_temple_padding_m: f32,
}

pub(super) fn supports_native_eyewear(skin: oren_shared::skins::SkinId) -> bool {
    crate::supplied_skins::SOURCES
        .iter()
        .find(|source| source.skin_id == skin.get())
        .is_some_and(|source| native::profile(source).is_ok())
}
/// Measure the current shaped body/eye meshes of a loaded model. Call after
/// `wardrobe::dress_models` has applied Appearance, then only when it changes.
/// Hair, garment, accessory and invisible sole geometry are excluded by type/name.
pub fn measure_eyewear(world: &World, model: Entity) -> Result<EyewearFit, &'static str> {
    if let Some(face) = world.get::<NativeFaceFit>(model) {
        return Ok(face.0.clone());
    }
    let original = if world.get::<NativeModel>(model).is_some() {
        Some(supplied::head(world, model).ok_or("original skin is not ready")?)
    } else {
        None
    };
    measure_bound_eyewear(world, model, original)
}

fn measure_bound_eyewear(
    world: &World,
    model: Entity,
    original: Option<supplied::NativeHead>,
) -> Result<EyewearFit, &'static str> {
    let meshes = world
        .get_resource::<Assets<Mesh>>()
        .ok_or("meshes unavailable")?;
    let inverse = world
        .get_resource::<Assets<SkinnedMeshInverseBindposes>>()
        .ok_or("inverse binds unavailable")?;
    let original = if let Some(rig) = original {
        Some((rig.scene, rig.bone, native::profile(rig.source)?))
    } else {
        None
    };
    let mut pending = vec![original.map_or(model, |(scene, _, _)| scene)];
    let mut entities = Vec::new();
    while let Some(entity) = pending.pop() {
        if entities.len() >= 4096 {
            return Err("model hierarchy exceeds accessory budget");
        }
        entities.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    let head = if let Some((_, head, _)) = original {
        head
    } else {
        let mut heads = entities
            .iter()
            .copied()
            .filter(|e| world.get::<Name>(*e).map(Name::as_str) == Some("Head"));
        let head = heads.next().ok_or("model must contain a Head bone")?;
        if heads.next().is_some() {
            return Err("model must contain exactly one Head bone");
        }
        head
    };
    let mut body = Vec::new();
    let mut eyes = Vec::new();
    let mut body_triangles = Vec::new();
    let mut original_irises = None;
    let mut head_bind: Option<Mat4> = None;
    for entity in entities {
        if world.get::<AccessoryMeshPart>(entity).is_some() {
            continue;
        }
        let Some(name) = world.get::<GltfMaterialName>(entity) else {
            continue;
        };
        let is_eye = original.is_none() && name.0 == "Eyes";
        let is_body = original.map_or_else(
            || name.0.starts_with("Body:"),
            |(_, _, face)| name.0 == face.material,
        );
        if !is_eye && !is_body {
            continue;
        }
        let handle = world.get::<Mesh3d>(entity).ok_or("body mesh missing")?;
        let mesh = meshes.get(&handle.0).ok_or("body mesh not loaded")?;
        let skin = world
            .get::<SkinnedMesh>(entity)
            .ok_or("body skin missing")?;
        let head_index = skin
            .joints
            .iter()
            .position(|e| *e == head)
            .ok_or("Head not in skin")?;
        let binds = inverse
            .get(&skin.inverse_bindposes)
            .ok_or("body binds missing")?;
        let bind = *binds.get(head_index).ok_or("Head bind missing")?;
        if !bind.is_finite() || bind.determinant().abs() < 1e-8 {
            return Err("invalid Head bind");
        }
        if head_bind.is_some_and(|old| {
            old.to_cols_array()
                .into_iter()
                .zip(bind.to_cols_array())
                .any(|(a, b)| (a - b).abs() > 1e-5)
        }) {
            return Err("body primitives have different bind frames");
        }
        head_bind = Some(bind);
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            return Err("body POSITION unavailable");
        };
        let Some(VertexAttributeValues::Uint16x4(joints)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
        else {
            return Err("body JOINTS_0 unavailable");
        };
        let Some(VertexAttributeValues::Float32x4(weights)) =
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        else {
            return Err("body WEIGHTS_0 unavailable");
        };
        if positions.len() > 600_000
            || positions.len() != joints.len()
            || positions.len() != weights.len()
        {
            return Err("body vertex arrays disagree");
        }
        if mesh.primitive_topology() != bevy::mesh::PrimitiveTopology::TriangleList {
            return Err("body is not a triangle list");
        }
        let mut head_vertices = Vec::with_capacity(positions.len());
        for ((position, joints), weights) in positions.iter().zip(joints).zip(weights) {
            if weights.iter().any(|w| !w.is_finite() || *w < 0.0)
                || joints.iter().any(|j| usize::from(*j) >= skin.joints.len())
            {
                return Err("invalid head skin influences");
            }
            let weight: f32 = joints
                .iter()
                .zip(weights)
                .filter(|(j, _)| usize::from(**j) == head_index)
                .map(|(_, w)| *w)
                .sum();
            head_vertices.push(weight > 0.5);
            if weight <= 0.5 {
                continue;
            }
            let position = Vec3::from_array(*position);
            if !position.is_finite() {
                return Err("nonfinite shaped head vertex");
            }
            if body.len() + eyes.len() >= 200_000 {
                return Err("head vertex budget exceeded");
            }
            if is_eye {
                eyes.push(position);
            } else if original.is_some() {
                body.push(native::model_to_fit(position));
            } else {
                body.push(position);
            }
        }
        {
            let indices: Vec<usize> = match mesh.indices() {
                Some(indices) if indices.len() <= 600_000 => indices.iter().collect(),
                Some(_) => return Err("head index budget exceeded"),
                None if positions.len() <= 600_000 => (0..positions.len()).collect(),
                None => return Err("head index budget exceeded"),
            };
            if !indices.len().is_multiple_of(3) {
                return Err("body is not a triangle list");
            }
            let triangles = indices.as_chunks::<3>().0;
            if let Some((_, _, face)) = original {
                if original_irises.is_some() {
                    return Err("duplicate original face material");
                }
                let Some(VertexAttributeValues::Float32x2(uv)) =
                    mesh.attribute(Mesh::ATTRIBUTE_UV_0)
                else {
                    return Err("original face UV unavailable");
                };
                original_irises = Some(native::original_irises(face, positions, uv, triangles)?);
            }
            for triangle in triangles {
                if triangle.iter().any(|i| *i >= positions.len()) {
                    return Err("head triangle index out of bounds");
                }
                if !triangle.iter().any(|i| head_vertices[*i]) {
                    continue;
                }
                let mut points = triangle.map(|i| Vec3::from_array(positions[i]));
                if points.iter().any(|p| !p.is_finite()) || body_triangles.len() >= 200_000 {
                    return Err("invalid or excessive head triangles");
                }
                if original.is_some() {
                    points = points.map(native::model_to_fit);
                }
                body_triangles.push(points);
            }
        }
    }
    if body_triangles.is_empty() {
        return Err("head surface triangles unavailable");
    }
    let head_bind = head_bind.ok_or("no body binds")?;
    if let (Some(centres), Some((_, _, face))) = (original_irises, original) {
        let source_from_fit = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        EyewearFit::from_centres(
            head,
            head_bind * source_from_fit,
            &body,
            centres,
            centres.len(),
            &body_triangles,
            face.shutter_temple_padding_m,
        )
    } else {
        EyewearFit::from_surface(head, head_bind, &body, &eyes, &body_triangles)
    }
}

impl EyewearFit {
    fn from_surface(
        head: Entity,
        head_from_model: Mat4,
        body: &[Vec3],
        eyes: &[Vec3],
        triangles: &[[Vec3; 3]],
    ) -> Result<Self, &'static str> {
        if body.len() < 32 || eyes.len() < 12 || body.iter().chain(eyes).any(|p| !p.is_finite()) {
            return Err("insufficient finite shaped head geometry");
        }
        let x_min = eyes.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let x_max = eyes.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let centre_x = (x_min + x_max) * 0.5;
        let mut eye_centres = [Vec3::ZERO; 2];
        for (side, centre) in eye_centres.iter_mut().enumerate() {
            let points: Vec<_> = eyes
                .iter()
                .filter(|p| (p.x < centre_x) == (side == 0))
                .collect();
            if points.len() < 6 {
                return Err("cannot separate both shaped eyes");
            }
            let min = points
                .iter()
                .fold(Vec3::splat(f32::INFINITY), |a, p| a.min(**p));
            let max = points
                .iter()
                .fold(Vec3::splat(f32::NEG_INFINITY), |a, p| a.max(**p));
            *centre = (min + max) * 0.5;
        }
        Self::from_centres(
            head,
            head_from_model,
            body,
            eye_centres,
            eyes.len(),
            triangles,
            0.006,
        )
    }

    fn from_centres(
        head: Entity,
        head_from_model: Mat4,
        body: &[Vec3],
        eye_centres: [Vec3; 2],
        sampled_eye_vertices: usize,
        triangles: &[[Vec3; 3]],
        shutter_temple_padding_m: f32,
    ) -> Result<Self, &'static str> {
        let eye_distance = eye_centres[1].x - eye_centres[0].x;
        if !(0.035..=0.095).contains(&eye_distance) {
            return Err("unsupported interpupillary scale");
        }
        let eye_y = (eye_centres[0].y + eye_centres[1].y) * 0.5;
        let band = if triangles.is_empty() {
            // Only the explicit point-cloud unit fixture uses this branch.
            body.iter()
                .copied()
                .filter(|p| (p.y - eye_y).abs() <= 0.045)
                .collect()
        } else {
            contour::height_band(triangles, eye_y - 0.045, eye_y + 0.045)
        };
        if band.len() < 12 {
            return Err("head cross section unavailable");
        }
        let min = band
            .iter()
            .fold(Vec3::splat(f32::INFINITY), |a, p| a.min(*p));
        let max = band
            .iter()
            .fold(Vec3::splat(f32::NEG_INFINITY), |a, p| a.max(*p));
        let width = max.x - min.x;
        if !(0.09..=0.25).contains(&width) || !(0.07..=0.30).contains(&(max.z - min.z)) {
            return Err("unsupported measured head dimensions");
        }
        let lens_radius_m = Vec2::new(eye_distance * 0.38, eye_distance * 0.27);
        let (front_z_m, bridge_path_m) = if triangles.is_empty() {
            // The explicit point-cloud unit fixture has no continuous surface
            // to clip. Retain its conservative envelope interpretation.
            let front = max.z + 0.0046;
            (
                front,
                contour::bridge(eye_centres, lens_radius_m.x, front, front),
            )
        } else {
            contour::front_profile(triangles, eye_centres, lens_radius_m)?
        };
        let arm_end_z_m = min.z + (max.z - min.z) * 0.38;
        let arm_paths_m = contour::temples(
            &band,
            triangles,
            eye_centres,
            lens_radius_m.x,
            front_z_m,
            arm_end_z_m,
        )?;
        let result = Self {
            head,
            eye_centres,
            head_width_m: width,
            // 3 mm surface gap plus the 1.6 mm tube radius; no fixed head size.
            front_z_m,
            bridge_path_m,
            arm_x_m: [min.x - 0.0046, max.x + 0.0046],
            arm_end_z_m,
            arm_paths_m,
            lens_radius_m,
            head_from_model,
            sampled_body_vertices: body.len(),
            sampled_eye_vertices,
            shutter_temple_padding_m,
        };
        result.validate()?;
        Ok(result)
    }

    /// Validate sizes before generating/exporting a mesh or accepting an old fit.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.head_from_model.is_finite()
            || self.head_from_model.determinant() < 1e-8
            || !(-0.002..=0.006).contains(&self.shutter_temple_padding_m)
            || self.eye_centres.iter().any(|p| !p.is_finite())
            || !self.arm_x_m.into_iter().all(f32::is_finite)
            || !self.front_z_m.is_finite()
            || !self.arm_end_z_m.is_finite()
            || !self.lens_radius_m.is_finite()
            || self.lens_radius_m.min_element() < 0.005
            || self.lens_radius_m.max_element() > 0.06
            || !(0.09..=0.25).contains(&self.head_width_m)
            || self.arm_x_m[0] >= self.arm_x_m[1]
            || self.arm_end_z_m >= self.front_z_m
            || !(2..=32).contains(&self.bridge_path_m.len())
            || self.bridge_path_m.iter().any(|point| !point.is_finite())
            || self
                .bridge_path_m
                .windows(2)
                .any(|pair| pair[0].distance_squared(pair[1]) < 1e-12)
            || self.arm_paths_m.iter().any(|path| {
                !(2..=260).contains(&path.len())
                    || path.iter().any(|point| !point.is_finite())
                    || path.windows(2).any(|pair| {
                        pair[0].distance_squared(pair[1]) < 1e-12 || pair[1].z > pair[0].z + 1e-6
                    })
            })
        {
            return Err("invalid eyewear fit");
        }
        Ok(())
    }
}
