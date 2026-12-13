//! Single translucent mesh. No per-vehicle emitters in the render world,
//! no shadow draws, and a fixed number of vertices regardless of traffic.

use super::{CAPACITY, LIFE, Puff};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

const SIDES: usize = 8;
const VERTICES: usize = 1 + 2 * SIDES;

#[derive(Component)]
pub(super) struct Cloud {
    pub(super) puffs: Vec<Puff>,
}

pub(super) type Drawing<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static mut Cloud,
        &'static mut Transform,
        &'static mut Visibility,
    ),
>;

pub(super) fn spawn(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let material = StandardMaterial {
        base_color: Color::srgba(0.90, 0.94, 1.0, 1.0),
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        ..default()
    };
    commands.spawn((
        Name::new("Cold exhaust"),
        Cloud {
            puffs: Vec::with_capacity(CAPACITY),
        },
        Mesh3d(meshes.add(geometry())),
        MeshMaterial3d(materials.add(material)),
        Transform::IDENTITY,
        Visibility::Hidden,
        NotShadowCaster,
        NoFrustumCulling,
    ));
}

pub(super) fn geometry() -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![[0.0; 3]; VERTICES * CAPACITY],
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_NORMAL,
        vec![[0.0, 0.0, 1.0]; VERTICES * CAPACITY],
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0; 4]; VERTICES * CAPACITY]);
    let mut indices = Vec::with_capacity(CAPACITY * SIDES * 9);
    for slot in 0..CAPACITY {
        let start = slot * VERTICES;
        for side in 0..SIDES {
            let a = start + 1 + side;
            let b = start + 1 + (side + 1) % SIDES;
            indices
                .extend([start, a, b, a, a + SIDES, b, b, a + SIDES, b + SIDES].map(|i| i as u16));
        }
    }
    mesh.insert_indices(Indices::U16(indices));
    mesh
}

pub(super) fn write(mesh: &mut Mesh, camera: &Transform, puffs: &[Puff]) -> bool {
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    else {
        return false;
    };
    let mut opacity = [0.0; CAPACITY];
    let mut count = 0;
    for puff in puffs.iter().take(CAPACITY) {
        let centre = puff.centre() - camera.translation;
        let t = puff.age / LIFE;
        let radius = 0.075 + 0.38 * t;
        if centre.dot(*camera.forward()) < radius + 0.1 {
            continue;
        }
        opacity[count] = puff.density * (1.0 - t).powi(2);
        let start = count * VERTICES;
        positions[start] = centre.to_array();
        for side in 0..SIDES {
            let (sin, cos) = (std::f32::consts::TAU * side as f32 / SIDES as f32).sin_cos();
            let offset = (*camera.right() * cos + *camera.up() * sin * 0.88) * radius;
            positions[start + 1 + side] = (centre + offset * 0.45).to_array();
            positions[start + 1 + side + SIDES] = (centre + offset).to_array();
        }
        count += 1;
    }
    positions[count * VERTICES..].fill([0.0; 3]);
    let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR)
    else {
        return false;
    };
    for (vertices, alpha) in colors.as_chunks_mut::<VERTICES>().0.iter_mut().zip(opacity) {
        vertices[0] = [1.0, 1.0, 1.0, alpha];
        vertices[1..=SIDES].fill([1.0, 1.0, 1.0, 0.52 * alpha]);
        vertices[1 + SIDES..].fill([1.0, 1.0, 1.0, 0.0]);
    }
    count > 0
}
