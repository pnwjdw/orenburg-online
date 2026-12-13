//! Periodic capillary waves on the common water material. The seabed, the
//! two-sided water plane and swimming / camera heights stay at simulation level.
use super::finish::MapSurfaceMaterials;
use crate::{replication::ClientWorld, surface_textures};
use bevy::{math::Affine2, prelude::*};
use oren_mapgen::material::MapMaterial;
use std::f32::consts::TAU;

// Exactly 16 periods on each 256 m chunk. Local UVs retain sub-centimetre
// detail far from the origin. Both edges share phase with the ocean.
const METRES: f32 = 16.;
#[derive(Component)]
pub(super) struct Sheet;

pub(super) fn surface(mesh: &mut Mesh, positions: &[[f32; 3]]) {
    let uv: Vec<_> = positions
        .iter()
        .map(|&[x, _, z]| [x / METRES, z / METRES])
        .collect();
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_TANGENT,
        vec![[1., 0., 0., -1.]; positions.len()],
    );
}

fn height_sample(pos: Vec2) -> (Vec3, Vec3) {
    // All wave vectors are integral in the tile basis. Their relative phases
    // are warped by the long swell, breaking up straight, repeating ridges.
    let p = pos * TAU;
    let bend = (p.x * 2. + p.y).sin() * 0.63 + (p.y * 3. - p.x).cos() * 0.44;
    let mut slope = Vec2::ZERO;
    for (x, z, weight, phase) in [
        (2., 5., 0.035, 0.2),
        (3., -8., 0.043, 1.8),
        (-1., 15., 0.065, 3.8),
        (7., 21., 0.044, 0.7),
        (-10., 24., 0.039, 2.1),
        (8., 32., 0.044, 2.6),
        (20., -13., 0.03, 4.2),
        (-5., 49., 0.039, 0.3),
        (19., 66., 0.029, 3.4),
        (-24., 78., 0.023, 1.3),
        (33., 91., 0.018, 2.9),
        (-38., 115., 0.014, 1.7),
    ] {
        let k = Vec2::new(x, z);
        let crest = (p.dot(k) + phase + bend * (0.25 + 0.035 * z)).cos();
        slope += k.normalize() * crest * weight;
    }
    let shine = (slope.y * 0.68 + slope.x * 0.37 + 0.01 * bend).clamp(-0.2, 0.19);
    let albedo = Vec3::new(0.74, 0.84, 0.86) + Vec3::new(1.2, 0.89, 0.71) * shine;
    let normal = Vec3::new(-slope.x, -slope.y, 1.).normalize();
    (albedo.min(Vec3::ONE), normal * 0.5 + Vec3::splat(0.5))
}

fn sheets() -> [Image; 2] {
    const SIDE: usize = surface_textures::SIZE;
    let mut color = Vec::with_capacity(SIDE * SIDE);
    let mut normals = Vec::with_capacity(SIDE * SIDE);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let at = (Vec2::new(x as f32, y as f32) + Vec2::splat(0.5)) / SIDE as f32;
            let (rgb, n) = height_sample(at);
            color.push(rgb.to_array());
            normals.push(n.to_array());
        }
    }
    [
        surface_textures::texture(color, true),
        surface_textures::texture(normals, false),
    ]
}

pub(super) fn install(world: &mut World, map: &mut MapSurfaceMaterials) {
    let Some(mut images) = world.get_resource_mut::<Assets<Image>>() else {
        return;
    };
    let [albedo, normal] = sheets().map(|image| images.add(image));
    let mut materials = world.resource_mut::<Assets<StandardMaterial>>();
    let handle = map.for_chunk(MapMaterial::Water, None, &mut materials);
    if let Some(mut material) = materials.get_mut(&handle) {
        material.base_color_texture = Some(albedo);
        material.normal_map_texture = Some(normal);
        material.perceptual_roughness = 0.265;
        material.reflectance = 0.39;
    }
}

fn drift(phase: Vec2, wind: Vec2, seconds: f32) -> Vec2 {
    let speed = Vec2::new(0.034, 0.115) + wind.clamp_length_max(12.) * 0.022;
    (phase - speed * (seconds / METRES)).rem_euclid(Vec2::ONE)
}

#[derive(Default)]
pub(super) struct Flow {
    phase: Vec2,
    age: f32,
}

pub(super) fn update(
    mut flow: Local<Flow>,
    time: Res<Time>,
    water: Query<(&MeshMaterial3d<StandardMaterial>, &ViewVisibility), With<Sheet>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    client: Option<Res<ClientWorld>>,
) {
    let dt = time.delta_secs();
    flow.age += dt;
    if flow.age < 1. / 30. {
        return;
    }
    let elapsed = std::mem::take(&mut flow.age);
    let wind = client
        .as_ref()
        .and_then(|world| {
            let tick = world.snapshots.latest()?.tick;
            world
                .raw_climate_at_tick(tick)
                .map(|c| Vec2::from_array(c.air.wind_xz_mps))
        })
        .unwrap_or_default();
    flow.phase = drift(flow.phase, wind, elapsed);
    if let Some((handle, _)) = water.iter().find(|(_, visible)| visible.get())
        && let Some(mut material) = materials.get_mut(&handle.0)
    {
        material.uv_transform = Affine2::from_translation(flow.phase);
    }
}
