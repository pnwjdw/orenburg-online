//! One texture and one dynamic, depth-tested draw for both kinds of imprint.
use super::{Mark, Pattern, opacity};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use oren_shared::ClimateSurfaces;
use std::collections::VecDeque;

const SIZE: u32 = 96;

fn ink(x: u32, y: u32) -> [u8; 4] {
    let u = (x % SIZE) as f32 / (SIZE - 1) as f32;
    let v = y as f32 / (SIZE - 1) as f32;
    let lateral = u * 2. - 1.;
    let (edge, tread) = if x < SIZE {
        // Rounded toe, narrow arch and independent heel. Mirror UV for right.
        let toe = Vec2::new((lateral + 0.07) / 0.88, (v - 0.31) / 0.30).length();
        let heel = Vec2::new((lateral - 0.09) / 0.71, (v - 0.825) / 0.156).length();
        let arch = Vec2::new((lateral - 0.28) / 0.45, (v - 0.585) / 0.17).length();
        let tread = (v * 12. + lateral.abs() * 0.43).fract() < 0.65 && lateral.abs() > 0.09;
        (toe.min(heel).min(arch), tread)
    } else {
        let side = lateral.abs();
        let diagonal = (4. * v + 0.68 * side).fract() < 0.7;
        (side / 0.93, diagonal && !(0.32..0.42).contains(&side))
    };
    if edge > 1. {
        return [0; 4];
    }
    let alpha = if edge > 0.92 {
        142
    } else if tread {
        174
    } else {
        90
    };
    [91, 109, 128, alpha]
}

fn atlas() -> Image {
    let data = (0..SIZE)
        .flat_map(|y| (0..2 * SIZE).flat_map(move |x| ink(x, y)))
        .collect();
    Image::new(
        Extent3d {
            width: SIZE * 2,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn uv(pattern: Pattern) -> [[f32; 2]; 4] {
    let shift = if pattern == Pattern::Tire { 0.5 } else { 0. };
    let inset = 0.25 / SIZE as f32;
    let mut left = shift + inset;
    let mut right = shift + 0.5 - inset;
    if pattern == Pattern::Right {
        std::mem::swap(&mut left, &mut right);
    }
    [[left, 1.], [right, 1.], [left, 0.], [right, 0.]]
}

fn mesh_for(marks: &VecDeque<Mark>, now: f64, climate: ClimateSurfaces) -> Mesh {
    let mut points = Vec::with_capacity(4 * marks.len());
    let mut normals = Vec::with_capacity(4 * marks.len());
    let mut colors = Vec::with_capacity(4 * marks.len());
    let mut uvs = Vec::with_capacity(4 * marks.len());
    let mut indices = Vec::with_capacity(6 * marks.len());
    for mark in marks {
        let i = points.len() as u32;
        let alpha = opacity(
            mark.layer.snow(climate).min(mark.snow),
            (now - mark.time) as f32,
        );
        points.extend(mark.quad.map(|p| p.to_array()));
        uvs.extend(uv(mark.pattern));
        normals.extend([mark.normal.to_array(); 4]);
        colors.extend([[1., 1., 1., alpha]; 4]);
        indices.extend([i, i + 1, i + 2, i + 2, i + 1, i + 3]);
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, points);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

pub(super) struct Batch {
    entity: Entity,
    mesh: Handle<Mesh>,
}
impl Batch {
    pub(super) fn show(
        world: &mut World,
        current: &mut Option<Self>,
        marks: &VecDeque<Mark>,
        now: f64,
        climate: ClimateSurfaces,
    ) {
        if marks.is_empty() {
            if let Some(batch) = current {
                world.entity_mut(batch.entity).insert(Visibility::Hidden);
            }
            return;
        }
        let mesh = mesh_for(marks, now, climate);
        if let Some(batch) = current {
            if let Some(mut slot) = world.resource_mut::<Assets<Mesh>>().get_mut(&batch.mesh) {
                *slot = mesh;
            }
            world.entity_mut(batch.entity).insert(Visibility::Visible);
            return;
        }
        let image = world.resource_mut::<Assets<Image>>().add(atlas());
        let mat = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color_texture: Some(image),
                alpha_mode: AlphaMode::Blend,
                perceptual_roughness: 0.94,
                reflectance: 0.24,
                cull_mode: None,
                ..default()
            });
        let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
        let id = world
            .spawn((
                Name::new("Следы на снегу"),
                Mesh3d(handle.clone()),
                MeshMaterial3d(mat),
                Transform::IDENTITY,
                Visibility::Visible,
                NoFrustumCulling,
                NotShadowCaster,
            ))
            .id();
        *current = Some(Self {
            entity: id,
            mesh: handle,
        });
    }
}
