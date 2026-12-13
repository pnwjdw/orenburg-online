//! Near-view roadside markers for bus stops already present in the verified map.

mod benches;
mod orientation;

use super::Scene;
use bevy::{asset::RenderAssetUsages, light::NotShadowCaster, mesh::PrimitiveTopology, prelude::*};
use oren_mapgen::{
    chunks::ChunkId,
    storage::MapStorage,
    streaming::Level,
    tile_data::{BUS_STOP_OSM, Tile, dry_roadside_support_with_neighbours},
};
use std::{collections::BTreeMap, io, sync::Arc};
use tracing::warn;

#[derive(Clone, Copy, Component, Debug, PartialEq)]
pub(super) struct Site {
    osm_id: i64,
    base_mm: [i32; 3],
    yaw: f32,
    bench: Option<benches::Bench>,
}

#[derive(Default)]
struct Neighbours<'a> {
    map: Option<&'a MapStorage>,
    tiles: BTreeMap<ChunkId, Option<Arc<Tile>>>,
}

impl Neighbours<'_> {
    fn read(&mut self, id: ChunkId) -> Option<Arc<Tile>> {
        let map = self.map?;
        self.tiles
            .entry(id)
            .or_insert_with(|| match map.load_tile(id) {
                Ok(tile) => Some(Arc::new(tile)),
                Err(error) => {
                    if error.kind() != io::ErrorKind::NotFound {
                        warn!(?id, %error, "Не удалось проверить соседний тайл остановки");
                    }
                    None
                }
            })
            .clone()
    }
}

pub(super) fn prepare(tile: &Tile, level: Level, map: Option<&MapStorage>) -> Vec<Site> {
    if level != Level::Near {
        return Vec::new();
    }
    let [width, _] = ChunkId { x: 1, z: 0 }.origin_mm();
    let mut nodes = BTreeMap::<i64, Option<[i32; 3]>>::new();
    for stop in &tile.objects {
        let [x, _, z] = stop.point;
        if stop.kind != BUS_STOP_OSM
            || stop.osm_id <= 0
            || ![x, z]
                .into_iter()
                .all(|axis| (0..width).contains(&i64::from(axis)))
        {
            continue;
        }
        nodes
            .entry(stop.osm_id)
            .and_modify(|old| {
                if *old != Some(stop.point) {
                    *old = None;
                }
            })
            .or_insert(Some(stop.point));
    }
    let mut sites = BTreeMap::new();
    let mut neighbours = Neighbours { map, ..default() };
    for (osm_id, point) in nodes {
        let Some(point @ [x, _, z]) = point else {
            continue;
        };
        let Some(y) = dry_roadside_support_with_neighbours(tile, point, |id| neighbours.read(id))
        else {
            continue;
        };
        let yaw = street_yaw(tile, [x, z]).or_else(|| {
            let id = orientation::nearby_road_tile(tile.id, [x, z])?;
            let neighbour = neighbours.read(id)?;
            orientation::street_yaw_across_seam(tile, [x, z], &[neighbour.as_ref()])
        });
        let Some(yaw) = yaw else {
            continue;
        };
        sites.entry([x, z]).or_insert(Site {
            osm_id,
            base_mm: [x, y, z],
            yaw,
            bench: benches::prepare(
                tile,
                map.map(MapStorage::index_sha256),
                osm_id,
                [x, y, z],
                yaw,
            ),
        });
    }
    sites.into_values().collect()
}

fn street_yaw(tile: &Tile, point: [i32; 2]) -> Option<f32> {
    // The source stop places the post. The nearest usable centreline gives
    // the two-faced procedural sign its visual direction.
    let point = Vec2::from_array(point.map(metres));
    tile.minimap_lines
        .iter()
        .copied()
        .filter_map(|[a, b]| {
            let [a, b] = if a <= b { [a, b] } else { [b, a] };
            let [a, b] = [a, b].map(|end| Vec2::from_array(end.map(metres)));
            let delta = b - a;
            let len2 = delta.length_squared();
            if len2 < 4.0_f32.powi(2) {
                return None;
            }
            let t = (point - a).dot(delta) / len2;
            if !(0.0..=1.0).contains(&t) {
                return None;
            }
            let distance2 = point.distance_squared(a + t * delta);
            (distance2 <= 24.0_f32.powi(2)).then_some((distance2, delta.x.atan2(delta.y)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
        .map(|(_, yaw)| yaw)
}

fn metres(mm: i32) -> f32 {
    (f64::from(mm) * 0.001) as f32
}

#[derive(Default)]
pub(super) struct BusStopSigns {
    shared: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
    bench: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

impl BusStopSigns {
    pub(super) fn spawn(
        &mut self,
        sites: Vec<Site>,
        tile_origin: Vec3,
        scene: &mut Scene<'_, '_>,
    ) -> Vec<Entity> {
        if sites.is_empty() {
            return Vec::new();
        }
        let (mesh, material) = self.shared.get_or_insert_with(|| {
            (
                scene.meshes.add(sign_mesh()),
                scene.materials.add(StandardMaterial {
                    perceptual_roughness: 0.78,
                    ..default()
                }),
            )
        });
        let mut entities = Vec::with_capacity(sites.len());
        for site in sites {
            entities.push(
                scene
                    .commands
                    .spawn((
                        Name::new(format!("Остановка OSM {}", site.osm_id)),
                        site,
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(material.clone()),
                        Transform::from_translation(
                            tile_origin + Vec3::from_array(site.base_mm.map(metres)),
                        )
                        .with_rotation(Quat::from_rotation_y(site.yaw)),
                        NotShadowCaster,
                    ))
                    .id(),
            );
            if let Some(bench) = site.bench {
                let (mesh, material) = self.bench.get_or_insert_with(|| {
                    (
                        scene.meshes.add(benches::mesh()),
                        scene.materials.add(StandardMaterial {
                            perceptual_roughness: 0.82,
                            ..default()
                        }),
                    )
                });
                entities.push(
                    scene
                        .commands
                        .spawn((
                            Name::new("Лавочка у остановки «Драматический театр»"),
                            Mesh3d(mesh.clone()),
                            MeshMaterial3d(material.clone()),
                            bench.transform(tile_origin),
                        ))
                        .id(),
                );
            }
        }
        entities
    }
}

fn sign_mesh() -> Mesh {
    const STEEL: [f32; 4] = [0.26, 0.28, 0.31, 1.0];
    const BLUE: [f32; 4] = [0.024, 0.156, 0.54, 1.0];
    const WHITE: [f32; 4] = [0.78, 0.82, 0.84, 1.0];
    let mut parts = Vec::new();
    let mut cuboid = |center, size, color| parts.push((center, size, color));

    cuboid([0.0, 1.15, 0.0], [0.066, 2.46, 0.066], STEEL);
    cuboid([0.0, 2.42, 0.0], [0.47, 0.54, 0.036], BLUE);
    for side in [-1.0_f32, 1.0] {
        let z = |depth| side * depth;
        cuboid([0.0, 2.43, z(0.020)], [0.365, 0.396, 0.003], WHITE);
        cuboid([0.0, 2.447, z(0.022)], [0.247, 0.140, 0.003], BLUE);
        cuboid([0.0, 2.472, z(0.024)], [0.199, 0.055, 0.002], WHITE);
        for wheel in [-0.075, 0.075] {
            cuboid([wheel, 2.366, z(0.022)], [0.042, 0.035, 0.003], BLUE);
        }
    }
    colored_mesh(parts)
}

fn colored_mesh(parts: impl IntoIterator<Item = ([f32; 3], [f32; 3], [f32; 4])>) -> Mesh {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut colors = Vec::new();
    for (center, size, color) in parts {
        let center = Vec3::from_array(center);
        let half = Vec3::from_array(size) * 0.5;
        for (normal, right, up) in [
            (Vec3::X, Vec3::Y, Vec3::Z),
            (Vec3::NEG_X, Vec3::Y, Vec3::NEG_Z),
            (Vec3::Y, Vec3::Z, Vec3::X),
            (Vec3::NEG_Y, Vec3::Z, Vec3::NEG_X),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        ] {
            let face = center + normal * half;
            let right = right * half;
            let up = up * half;
            let a = face - right - up;
            let b = face + right - up;
            let c = face + right + up;
            let d = face - right + up;
            positions.extend([a, b, c, a, c, d].map(|point| point.to_array()));
            normals.extend([normal.to_array(); 6]);
            colors.extend([color; 6]);
        }
    }
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
}
