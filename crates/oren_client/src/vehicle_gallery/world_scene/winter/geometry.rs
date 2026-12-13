//! Cut the overlay out of real GLB triangles. It stays parented to the same
//! primitive, so opening the hood and losing a window affect their cover too.

use super::super::Overlay;
use super::{
    BodyBounds, Levels,
    material::{Layer, Palette},
};
use bevy::{
    asset::RenderAssetUsages,
    gltf::GltfMaterialName,
    light::NotShadowCaster,
    math::Affine3A,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};

const MAX_SHELLS: usize = 24;
const MAX_TRIANGLES: usize = 24_000;

struct Part {
    entity: Entity,
    mesh: AssetId<Mesh>,
    to_root: Affine3A,
    layer: Layer,
    panel: bool,
}

struct Binding {
    shell: Entity,
    layer: Layer,
}

#[derive(Default)]
pub(super) struct Shells {
    bindings: Vec<Binding>,
    sources: Vec<(Entity, AssetId<Mesh>)>,
    last: Levels,
    next_scan: u64,
}

impl Shells {
    pub(super) fn clear(&mut self, world: &mut World) {
        for binding in self.bindings.drain(..) {
            if let Ok(entity) = world.get_entity_mut(binding.shell) {
                entity.despawn();
            }
        }
        self.sources.clear();
        self.last = Levels::default();
        self.next_scan = 0;
    }

    pub(super) fn apply(
        &mut self,
        world: &mut World,
        root: Entity,
        tick: u64,
        levels: Levels,
        materials: &mut Palette,
    ) {
        let changed = self.sources.iter().any(|(entity, id)| {
            world
                .get::<Mesh3d>(*entity)
                .is_none_or(|mesh| mesh.0.id() != *id)
        });
        if tick >= self.next_scan || changed {
            let parts = parts(world, root);
            let sources = parts.iter().map(|p| (p.entity, p.mesh)).collect::<Vec<_>>();
            if sources != self.sources {
                self.clear(world);
                self.sources = sources;
                self.attach(world, root, parts);
            }
            self.next_scan = tick + u64::from(oren_shared::SIMULATION_HZ);
        }
        if self.last == levels {
            return;
        }
        self.last = levels;
        for binding in &self.bindings {
            let level = binding.layer.level(levels);
            if level == 0 {
                if let Some(mut visibility) = world.get_mut::<Visibility>(binding.shell) {
                    visibility.set_if_neq(Visibility::Hidden);
                }
            } else {
                let handle = materials.get(world, binding.layer, level);
                if let Ok(mut shell) = world.get_entity_mut(binding.shell) {
                    shell.insert((MeshMaterial3d(handle), Visibility::Inherited));
                }
            }
        }
    }

    fn attach(&mut self, world: &mut World, root: Entity, parts: Vec<Part>) {
        let Some(bounds) = world.get::<BodyBounds>(root).copied() else {
            return;
        };
        let mut budget = MAX_TRIANGLES;
        for part in parts {
            if self.bindings.len() >= MAX_SHELLS || budget == 0 {
                break;
            }
            let Some(source) = world.resource::<Assets<Mesh>>().get(part.mesh) else {
                continue;
            };
            let Some((mesh, count)) = surface(source, &part, bounds, budget) else {
                continue;
            };
            budget -= count;
            let handle = world.resource_mut::<Assets<Mesh>>().add(mesh);
            let shell = world
                .spawn((
                    Overlay,
                    Name::new(if part.layer == Layer::Snow {
                        "vehicle-snow"
                    } else {
                        "vehicle-frost"
                    }),
                    Mesh3d(handle),
                    Transform::IDENTITY,
                    Visibility::Hidden,
                    NotShadowCaster,
                    ChildOf(part.entity),
                ))
                .id();
            self.bindings.push(Binding {
                shell,
                layer: part.layer,
            });
        }
    }
}

fn classify(node: &str, material: &str, alpha: bool) -> Option<(Layer, bool)> {
    let windscreen = node == "glass_windshield" || node.contains("windscreen");
    let window = node.starts_with("glass_") || node.contains("window");
    let panel = matches!(node, "hood" | "trunk" | "roof");
    if !matches!(node, "body" | "hood" | "trunk" | "roof")
        && !node.starts_with("door_")
        && !window
        && !windscreen
    {
        return None;
    }
    if material.contains("light") || material.contains("mirror") {
        return None;
    }
    if windscreen {
        return Some((Layer::Windscreen, false));
    }
    if window || (alpha && (material.contains("glass") || material.contains("window"))) {
        return Some((Layer::Glass, false));
    }
    if !alpha && (material.contains("paint") || material.contains("primary") || node == "roof") {
        return Some((Layer::Snow, panel));
    }
    None
}

fn parts(world: &World, root: Entity) -> Vec<Part> {
    let mut list = Vec::new();
    let mut queue = vec![(root, Affine3A::IDENTITY)];
    while let Some((owner, to_root)) = queue.pop() {
        let Some(children) = world.get::<Children>(owner) else {
            continue;
        };
        let node = world.get::<Name>(owner).map_or("", Name::as_str);
        for child in children.iter() {
            if world.get::<Overlay>(child).is_some() {
                continue;
            }
            let Some(local) = world.get::<Transform>(child) else {
                continue;
            };
            let transform = to_root * local.compute_affine();
            let Some(mesh) = world.get::<Mesh3d>(child) else {
                queue.push((child, transform));
                continue;
            };
            let Some(name) = world.get::<GltfMaterialName>(child) else {
                continue;
            };
            let Some(material) = world
                .get::<MeshMaterial3d<StandardMaterial>>(child)
                .and_then(|h| world.resource::<Assets<StandardMaterial>>().get(&h.0))
            else {
                continue;
            };
            let alpha = matches!(
                material.alpha_mode,
                AlphaMode::Blend | AlphaMode::Premultiplied
            );
            if let Some((layer, panel)) = classify(node, &name.0.to_ascii_lowercase(), alpha) {
                list.push(Part {
                    entity: child,
                    mesh: mesh.0.id(),
                    to_root: transform,
                    layer,
                    panel,
                });
            }
        }
    }
    list.sort_by_key(|part| match part.layer {
        Layer::Windscreen => 0,
        Layer::Snow => 1,
        Layer::Glass => 2,
    });
    list
}

fn exposed(part: &Part, bounds: BodyBounds, triangle: [Vec3; 3]) -> bool {
    let [a, b, c] = triangle.map(|point| part.to_root.transform_point3(point));
    let centre = (a + b + c) / 3.0;
    let [low, high] = bounds.0;
    let height = (centre.y - low.y) / (high.y - low.y).max(0.1);
    match part.layer {
        Layer::Snow => {
            let up = (b - a).cross(c - a).normalize_or_zero().y;
            up > 0.52 && height > if part.panel { 0.25 } else { 0.63 }
        }
        Layer::Glass => height > 0.39,
        Layer::Windscreen => true,
    }
}

fn surface(source: &Mesh, part: &Part, bounds: BodyBounds, budget: usize) -> Option<(Mesh, usize)> {
    if source.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let VertexAttributeValues::Float32x3(positions) = source.attribute(Mesh::ATTRIBUTE_POSITION)?
    else {
        return None;
    };
    let VertexAttributeValues::Float32x3(normals) = source.attribute(Mesh::ATTRIBUTE_NORMAL)?
    else {
        return None;
    };
    let mut old_to_new = vec![u32::MAX; positions.len()];
    let mut indices = Vec::new();
    let mut points = Vec::new();
    let mut directions = Vec::new();
    let mut projected = Vec::new();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    let mut raw = source.indices().map(Indices::iter);
    let mut sequential = 0..positions.len();
    let mut next = || match raw.as_mut() {
        Some(it) => it.next(),
        None => sequential.next(),
    };
    while let (Some(a), Some(b), Some(c)) = (next(), next(), next()) {
        let triangle =
            [*positions.get(a)?, *positions.get(b)?, *positions.get(c)?].map(Vec3::from_array);
        if !exposed(part, bounds, triangle) {
            continue;
        }
        if indices.len() / 3 >= budget {
            return None;
        }
        for index in [a, b, c] {
            let slot = old_to_new.get_mut(index)?;
            if *slot == u32::MAX {
                *slot = points.len() as u32;
                let local = Vec3::from_array(positions[index]);
                let normal = Vec3::from_array(*normals.get(index)?);
                let root = part.to_root.transform_point3(local);
                lo = lo.min(root);
                hi = hi.max(root);
                projected.push(root);
                points.push((local + normal * 0.0015).to_array());
                directions.push(normal.to_array());
            }
            indices.push(*slot);
        }
    }
    if indices.is_empty() {
        return None;
    }
    let count = indices.len() / 3;
    let span = (hi - lo).max(Vec3::splat(0.001));
    let uv: Vec<[f32; 2]> = projected
        .into_iter()
        .map(|p| {
            let unit = (p - lo) / span;
            if part.layer == Layer::Snow {
                [unit.x, unit.z]
            } else if span.z > span.x {
                [unit.z, unit.y]
            } else {
                [unit.x, unit.y]
            }
        })
        .collect();
    let mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, points)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, directions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uv)
    .with_inserted_indices(Indices::U32(indices));
    Some((mesh, count))
}
