//! The supplied Amazing frame retains its original mesh, colours and texture.
use super::*;
use bevy::{
    gltf::{Gltf, GltfMaterial, GltfMesh},
    mesh::{PrimitiveTopology, VertexAttributeValues},
    pbr::gltf::standard_material_from_gltf_material,
};

pub(super) const FILE: &str = "characters/accessories/shutter-green.glb";
pub(super) const SOURCE_GRAY: f32 = 120.0 / 255.0;
const SHA: &str = "6fc1d389450a7d08f13b87d232ed62cf9ea53570f9c0cfab3585b1e31d9c2328";

/// Rows in the wardrobe can become available once this source is fully loaded.
#[derive(Default, Resource)]
pub struct ShutterFrameSource(Option<Handle<Gltf>>);

impl ShutterFrameSource {
    /// Whether the exact pinned source, mesh and texture are available.
    pub fn ready(&self, server: &AssetServer) -> bool {
        self.0
            .as_ref()
            .is_some_and(|model| server.is_loaded_with_dependencies(model))
    }
}

pub(in crate::view) fn load(
    server: Option<Res<AssetServer>>,
    mut source: ResMut<ShutterFrameSource>,
) {
    let Some(server) = server else { return };
    match super::super::assets::verify(FILE, SHA) {
        Ok(()) => source.0 = Some(server.load(FILE)),
        Err(error) => warn!("Supplied shutter frame {FILE}: {error}"),
    }
}

pub(super) fn fitted(
    world: &World,
    fit: &EyewearFit,
) -> Result<(Mesh, StandardMaterial), &'static str> {
    let model = world
        .get_resource::<ShutterFrameSource>()
        .and_then(|source| source.0.as_ref())
        .and_then(|handle| world.get_resource::<Assets<Gltf>>()?.get(handle))
        .ok_or("supplied shutter frame is unavailable")?;
    let [mesh] = model.meshes.as_slice() else {
        return Err("supplied shutter frame must have one mesh");
    };
    let model_mesh = world
        .get_resource::<Assets<GltfMesh>>()
        .and_then(|assets| assets.get(mesh))
        .ok_or("supplied shutter mesh is unavailable")?;
    let [primitive] = model_mesh.primitives.as_slice() else {
        return Err("supplied shutter frame must have one surface");
    };
    let mesh = world
        .get_resource::<Assets<Mesh>>()
        .and_then(|meshes| meshes.get(&primitive.mesh))
        .ok_or("supplied shutter geometry is unavailable")?;
    let material = primitive
        .material
        .as_ref()
        .and_then(|handle| world.get_resource::<Assets<GltfMaterial>>()?.get(handle))
        .filter(|material| material.base_color_texture.is_some())
        .ok_or("supplied shutter texture is unavailable")?;
    Ok((
        fitted_mesh(mesh, fit)?,
        standard_material_from_gltf_material(material),
    ))
}

pub(super) fn fitted_mesh(mesh: &Mesh, fit: &EyewearFit) -> Result<Mesh, &'static str> {
    fit.validate()?;
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList
        || mesh.indices().map(|indices| indices.len()) != Some(948 * 3)
        || !mesh.contains_attribute(Mesh::ATTRIBUTE_UV_0)
    {
        return Err("supplied shutter mesh differs from the verified source");
    }
    let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
    else {
        return Err("supplied shutter mesh has no original vertex colour");
    };
    if colors.len() != mesh.count_vertices()
        || colors
            .iter()
            .any(|color| *color != [SOURCE_GRAY, SOURCE_GRAY, SOURCE_GRAY, 1.0])
    {
        return Err("supplied shutter mesh has nonuniform original vertex colour");
    }
    let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return Err("supplied shutter positions are unavailable");
    };
    let position = points
        .iter()
        .map(|point| {
            bind_point(Vec3::from_array(*point), fit)
                .map(|point| fit.head_from_model.transform_point3(point).to_array())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut fitted = mesh.clone();
    // The source has one uniform factor. Apply it through the instance
    // material, bypassing the vertex-colour shader path for this asset.
    fitted.remove_attribute(Mesh::ATTRIBUTE_COLOR);
    fitted.insert_attribute(Mesh::ATTRIBUTE_POSITION, position);
    fitted.compute_smooth_normals();
    Ok(fitted)
}

pub(super) fn bind_point(point: Vec3, fit: &EyewearFit) -> Result<Vec3, &'static str> {
    // Source landmarks measured on the prepared 948-triangle mesh in metres.
    const LENS_MID: Vec2 = Vec2::new(0.000645, -0.025746);
    const EYE_SPAN: f32 = 0.09189;
    const HINGE_Z: f32 = 0.056;
    const TIP_Z: f32 = -0.07525466;
    const FRONT_OFFSET: f32 = -0.011;
    let eyes = (fit.eye_centres[0] + fit.eye_centres[1]) * 0.5;
    let scale = (fit.eye_centres[1].x - fit.eye_centres[0].x) / EYE_SPAN;
    let source_x = point.x - LENS_MID.x;
    let side = usize::from(source_x >= 0.0);
    let sign = if side == 0 { -1.0 } else { 1.0 };
    let depth = ((HINGE_Z - point.z) / (HINGE_Z - TIP_Z)).clamp(0.0, 1.0);
    let front_z = fit.front_z_m + FRONT_OFFSET;
    let z = if point.z > HINGE_Z {
        front_z + (point.z - HINGE_Z) * scale * 0.45
    } else {
        front_z.lerp(fit.arm_end_z_m - 0.004, depth)
    };
    let blend = (depth * 6.0).clamp(0.0, 1.0);
    let path_x = temple_x(&fit.arm_paths_m[side], z)?;
    // Continue the frame's original width into the arm, adjusting the two
    // sides independently to follow the measured head and its morphs.
    let arm_source_x = 0.080 - depth * 0.005;
    let arm_x =
        path_x + sign * fit.shutter_temple_padding_m + (source_x - sign * arm_source_x) * scale;
    Ok(Vec3::new(
        (eyes.x + source_x * scale).lerp(arm_x, blend),
        eyes.y + (point.y - LENS_MID.y) * scale,
        z,
    ))
}

fn temple_x(path: &[Vec3], z: f32) -> Result<f32, &'static str> {
    for pair in path.windows(2) {
        let [front, back] = [pair[0], pair[1]];
        if z >= back.z {
            let extent = front.z - back.z;
            let weight = if extent > 1e-6 {
                ((front.z - z) / extent).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return Ok(front.x.lerp(back.x, weight));
        }
    }
    path.last().map(|point| point.x).ok_or("empty temple path")
}
