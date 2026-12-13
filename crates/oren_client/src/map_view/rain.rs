//! Bounded, depth-tested rain and snow for the ordinary city camera.

mod shelter;
mod snow;
mod upload;
use self::shelter::Footprint;
pub(super) use self::shelter::Shelter;

use super::{MapView, camera_tile};
use crate::{
    arena_view::FollowCamera,
    replication::ClientWorld,
    sky_view::{Precipitation, SkySurfaceClimate},
};
use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::NoFrustumCulling,
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

const SIDE_CELLS: i32 = 8;
const DROPS_PER_CELL: u32 = 4;
const CAPACITY: usize = SIDE_CELLS as usize * SIDE_CELLS as usize * DROPS_PER_CELL as usize;
const CELL_M: f32 = 3.0;
const HEIGHT_M: f32 = 8.0;
const RADIUS_M: f32 = 12.0;
const NEAR_M: f32 = 1.8;
const CHUNK_EDGE_M: f32 = 0.001;

#[derive(Component)]
pub(super) struct RainBatch;

pub(super) fn install(app: &mut App) {
    spawn(app.world_mut());
    upload::install(app);
}

fn spawn(world: &mut World) {
    let mesh = world.resource_mut::<Assets<Mesh>>().add(empty_mesh());
    let atlas = world.resource_mut::<Assets<Image>>().add(snow::atlas());
    let material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color_texture: Some(atlas),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            cull_mode: None,
            ..default()
        });
    world.spawn((
        Name::new("City rain"),
        RainBatch,
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::IDENTITY,
        Visibility::Hidden,
        NoFrustumCulling,
        NotShadowCaster,
    ));
}

fn empty_mesh() -> Mesh {
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0; 3]; 4 * CAPACITY]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 4 * CAPACITY]);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, vec![snow::RAIN_UV[0]; 4 * CAPACITY]);
    let indices = (0..CAPACITY as u32).flat_map(|i| {
        let a = 4 * i;
        [a, a + 1, a + 2, a + 2, a + 1, a + 3]
    });
    mesh.insert_indices(Indices::U32(indices.collect()));
    mesh
}

type BatchQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static mut Name,
        &'static mut Transform,
        &'static mut Visibility,
    ),
    With<RainBatch>,
>;
type CityCamera<'w, 's> =
    Query<'w, 's, (&'static Camera, &'static Transform), (With<FollowCamera>, Without<RainBatch>)>;

pub(super) fn draw(
    view: NonSend<MapView>,
    climate: Res<SkySurfaceClimate>,
    game: Res<ClientWorld>,
    camera: CityCamera,
    mut batch: BatchQuery,
    meshes: ResMut<Assets<Mesh>>,
    direct: Option<Res<upload::Direct>>,
) {
    let Ok((handle, mut name, mut origin, mut visibility)) = batch.single_mut() else {
        return;
    };
    let source = camera
        .single()
        .ok()
        .filter(|(camera, _)| {
            camera.is_active
                && camera
                    .physical_viewport_size()
                    .is_some_and(|size| size.x != 0 && size.y != 0)
        })
        .filter(|_| climate.rain.is_some() || climate.snow.is_some())
        .filter(|_| game.identity.is_some() && game.disconnected.is_none());
    let Some((_, camera)) = source else {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    };
    let open = |area| outdoors(area, |id| view.active.get(&id)?.rain_shelter.as_ref());
    if !open(Footprint::point(camera.translation)) {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    }
    let count = upload::update_mesh(meshes.into(), handle.0.id(), direct.as_deref(), |mesh| {
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
        else {
            return None;
        };
        let mut frozen = [false; CAPACITY];
        let count = fill(camera, &climate, positions, &mut frozen, open);
        let Some(VertexAttributeValues::Float32x2(uv)) = mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0)
        else {
            return None;
        };
        for (quad, &flake) in uv.as_chunks_mut::<4>().0.iter_mut().zip(&frozen[..count]) {
            *quad = if flake { snow::SNOW_UV } else { snow::RAIN_UV };
        }
        Some(count)
    });
    let Some(count) = count else {
        visibility.set_if_neq(Visibility::Hidden);
        return;
    };
    let label = if climate.rain.is_some() {
        "City rain"
    } else {
        "City snow"
    };
    if name.as_str() != label {
        *name = Name::new(label);
    }
    origin.set_if_neq(Transform::from_translation(camera.translation));
    visibility.set_if_neq(if count == 0 {
        Visibility::Hidden
    } else {
        Visibility::Visible
    });
}

fn outdoors<'a>(
    area: Footprint,
    mut roof: impl FnMut(oren_mapgen::chunks::ChunkId) -> Option<&'a Shelter>,
) -> bool {
    if !area.min.is_finite() || !area.max.is_finite() || !area.bottom.is_finite() {
        return false;
    }
    let (Some(first), Some(last)) = (
        camera_tile(Vec3::new(
            area.min.x - CHUNK_EDGE_M,
            area.bottom,
            area.min.y - CHUNK_EDGE_M,
        )),
        camera_tile(Vec3::new(
            area.max.x + CHUNK_EDGE_M,
            area.bottom,
            area.max.y + CHUNK_EDGE_M,
        )),
    ) else {
        return false;
    };
    (first.x..=last.x).all(|x| {
        (first.z..=last.z).all(|z| {
            let id = oren_mapgen::chunks::ChunkId { x, z };
            roof(id).is_some_and(|cover| !cover.blocks(id, area))
        })
    })
}

fn fill(
    camera: &Transform,
    climate: &SkySurfaceClimate,
    positions: &mut [[f32; 3]],
    frozen: &mut [bool; CAPACITY],
    mut open: impl FnMut(Footprint) -> bool,
) -> usize {
    let eye = camera.translation;
    let forward = *camera.forward();
    let right = *camera.right();
    let [cx, cz] = [
        (eye.x / CELL_M).floor() as i32,
        (eye.z / CELL_M).floor() as i32,
    ];
    let mut emitted = 0;
    let limit = positions.len().min(CAPACITY * 4) / 4;
    for x in cx - SIDE_CELLS / 2..cx + SIDE_CELLS / 2 {
        for z in cz - SIDE_CELLS / 2..cz + SIDE_CELLS / 2 {
            for slot in 0..DROPS_PER_CELL {
                let seed = (x as u32).wrapping_mul(0x9e37_79b9)
                    ^ (z as u32).wrapping_mul(0x85eb_ca6b)
                    ^ (slot.wrapping_add(1)).wrapping_mul(0xc2b2_ae35);
                if emitted == limit {
                    continue;
                }
                // Disjoint intervals keep both populations stable through sleet,
                // and reserve exactly one possible quad for each world seed.
                let chance = unit(seed);
                let (quad, flake) = if let Some(rain) =
                    climate.rain.filter(|r| chance < r.intensity)
                {
                    (streak(eye, right, rain, x, z, seed), false)
                } else if let Some(snow) = climate.snow.filter(|s| chance >= 1.0 - s.intensity) {
                    (snow::flake(camera, snow, x, z, seed), true)
                } else {
                    continue;
                };
                let head = (quad[0] + quad[1]) * 0.5 - eye;
                if head.length_squared() > RADIUS_M * RADIUS_M
                    || head.dot(forward) < NEAR_M
                    || !open(Footprint::quad(quad))
                {
                    continue;
                }
                positions[4 * emitted..4 * emitted + 4]
                    .copy_from_slice(&quad.map(|point| (point - eye).to_array()));
                frozen[emitted] = flake;
                emitted += 1;
            }
        }
    }
    // Fixed indices and topology. Vacant slots have zero area, so a stale drop
    // cannot be drawn after intensity declines or a roof streams in.
    positions[4 * emitted..].fill([0.0; 3]);
    emitted
}

fn streak(
    eye: Vec3,
    camera_right: Vec3,
    rain: Precipitation,
    x: i32,
    z: i32,
    seed: u32,
) -> [Vec3; 4] {
    let [wind_x, wind_z] = rain.wind_xz_mps;
    let speed = 7.0 + 3.0 * unit(seed ^ 0x3d76_5abd);
    let bottom = eye.y - 4.0;
    let offset = f64::from(HEIGHT_M * unit(seed ^ 0x6e78_d351) - bottom);
    let y = (offset - rain.time_seconds * f64::from(speed)).rem_euclid(f64::from(HEIGHT_M)) as f32;
    let velocity = Vec3::new(wind_x * 0.28, -speed, wind_z * 0.28);
    let drift = velocity.with_y(0.0) * ((0.5 * HEIGHT_M - y) / speed);
    let head = Vec3::new(
        (x as f32 + unit(seed ^ 0x2c1b_3c6d)) * CELL_M,
        bottom + y,
        (z as f32 + unit(seed ^ 0x83d2_e9f1)) * CELL_M,
    ) + drift;
    let tail = head - velocity * (0.021 + 0.012 * unit(seed ^ 0xaf71_c931));
    let tangent = velocity
        .cross(head - eye)
        .try_normalize()
        .unwrap_or(camera_right);
    let side = tangent * 0.006;
    [head - side, head + side, tail - side, tail + side]
}

fn unit(mut seed: u32) -> f32 {
    seed ^= seed >> 16;
    seed = seed.wrapping_mul(0x7feb_352d);
    seed ^= seed >> 15;
    seed = seed.wrapping_mul(0x846c_a68b);
    seed ^= seed >> 16;
    (seed >> 8) as f32 / 16_777_216.0
}
