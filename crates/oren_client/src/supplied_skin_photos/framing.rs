use bevy::{
    gltf::gltf::Gltf,
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::{Assets, Entity, GlobalTransform, Mat4, Mesh, Mesh3d, Transform, Vec3, World},
};

const PREFERRED_MARGIN: f32 = 0.95;
const FITTED_MARGIN: f32 = 0.85;

pub(super) const FIELD_OF_VIEW: f32 = 38_f32.to_radians();
pub(super) const DEFAULT_ASPECT: f32 = 1280.0 / 720.0;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    pub(super) fn from_model(model: &Gltf, scene_transform: Transform) -> super::Result<Self> {
        let scene = model.default_scene().ok_or("Нет сцены исходного скина")?;
        let buffer = model.blob.as_deref().ok_or("Нет геометрии GLB скина")?;
        let studio = scene_transform.to_matrix();
        let mut pending = scene.nodes().map(|node| (node, studio)).collect::<Vec<_>>();
        let mut visited = std::collections::BTreeSet::new();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        while let Some((node, parent)) = pending.pop() {
            if !visited.insert(node.index()) || visited.len() > 128 {
                return Err("Некорректное дерево исходного скина".into());
            }
            let matrix = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
            pending.extend(node.children().map(|child| (child, matrix)));
            let Some(mesh) = node.mesh() else { continue };
            for primitive in mesh.primitives() {
                let positions = primitive
                    .reader(|_| Some(buffer))
                    .read_positions()
                    .ok_or("Не найдены вершины исходного скина")?;
                for point in positions {
                    let point = matrix.transform_point3(point.into());
                    if !point.is_finite() {
                        return Err("Повреждённые координаты исходного скина".into());
                    }
                    min = min.min(point);
                    max = max.max(point);
                }
            }
        }
        if !min.is_finite() || !max.is_finite() || max.y <= min.y {
            return Err("Нет измеримых границ исходного скина".into());
        }
        Ok(Self { min, max })
    }

    pub(super) fn view(self, preferred: Transform, rear: bool, aspect: f32) -> Transform {
        let vertical = (FIELD_OF_VIEW * 0.5).tan();
        let corners = self.corners();
        let inv_rotation = preferred.rotation.inverse();
        let preferred_is_framed = corners.iter().all(|vertex| {
            let local = inv_rotation * (*vertex - preferred.translation);
            let vertical_edge = -local.z * vertical * PREFERRED_MARGIN;
            local.z < -0.1
                && local.y.abs() <= vertical_edge
                && local.x.abs() <= vertical_edge * aspect
        });
        if preferred_is_framed {
            return preferred;
        }

        let center = (self.min + self.max) * 0.5;
        let size = self.max - self.min;
        let sign = if rear { -1.0 } else { 1.0 };
        let backward = if size.z > size.y * 1.2 {
            Vec3::new(0.62 * sign, 0.15, 0.78 * sign).normalize()
        } else {
            preferred.rotation * Vec3::Z
        };
        let right = Vec3::Y.cross(backward).normalize();
        let up = backward.cross(right);
        let vertical = vertical * FITTED_MARGIN;
        let horizontal = vertical * aspect;
        let distance = corners.into_iter().fold(0.0_f32, |distance, vertex| {
            let offset = vertex - center;
            let needed = (offset.dot(up).abs() / vertical)
                .max(offset.dot(right).abs() / horizontal)
                .max(0.1);
            distance.max(offset.dot(backward) + needed)
        });
        Transform::from_translation(center + backward * distance).looking_at(center, Vec3::Y)
    }

    pub(super) fn from_skinned_pose(
        world: &World,
        entities: &[Entity],
        parent_from_world: Mat4,
    ) -> super::Result<Self> {
        let meshes = world.resource::<Assets<Mesh>>();
        let inverse_bind = world.resource::<Assets<SkinnedMeshInverseBindposes>>();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut vertices = 0;
        for &entity in entities {
            let handle = world.get::<Mesh3d>(entity).ok_or("Нет позируемого меша")?;
            let mesh = meshes
                .get(&handle.0)
                .ok_or("Нет CPU-геометрии позируемого меша")?;
            let skin = world
                .get::<SkinnedMesh>(entity)
                .ok_or("Нет скелета позируемого меша")?;
            let inverse = inverse_bind
                .get(&skin.inverse_bindposes)
                .ok_or("Нет исходных inverse-bind")?;
            if skin.joints.len() != inverse.len() || skin.joints.is_empty() {
                return Err("Не совпала фактическая палитра для кадрирования".into());
            }
            let palette = skin
                .joints
                .iter()
                .zip(inverse.iter())
                .map(|(&node, bind)| {
                    world
                        .get::<GlobalTransform>(node)
                        .map(|global| global.to_matrix() * *bind)
                        .filter(|matrix| matrix.is_finite())
                        .ok_or_else(|| "Нет вычисленной матрицы позируемой кости".into())
                })
                .collect::<super::Result<Vec<_>>>()?;
            let (
                Some(VertexAttributeValues::Float32x3(positions)),
                Some(VertexAttributeValues::Uint16x4(indices)),
                Some(VertexAttributeValues::Float32x4(weights)),
            ) = (
                mesh.attribute(Mesh::ATTRIBUTE_POSITION),
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX),
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT),
            )
            else {
                return Err("Нет исходных позиций, суставов или весов позируемого меша".into());
            };
            vertices += positions.len();
            if vertices > 500_000
                || positions.len() != indices.len()
                || indices.len() != weights.len()
            {
                return Err("Не совпали размеры исходных потоков позы скина".into());
            }
            // The draw uses world_from_joint * inverse_bind and the weighted XYZ,
            // then applies the view. Visibility never changes this geometry.
            for ((&point, &slots), &weights) in positions.iter().zip(indices).zip(weights) {
                let point = Vec3::from_array(point);
                let mut world_point = Vec3::ZERO;
                for (slot, weight) in slots.into_iter().zip(weights) {
                    let matrix = palette
                        .get(usize::from(slot))
                        .ok_or("Вес вне исходной палитры")?;
                    world_point += matrix.transform_point3(point) * weight;
                }
                let local = parent_from_world.transform_point3(world_point);
                if !local.is_finite() {
                    return Err("Неконечная вершина сыгранной позы".into());
                }
                min = min.min(local);
                max = max.max(local);
            }
        }
        if !min.is_finite() || !max.is_finite() || max.y <= min.y {
            return Err("Нет измеримых границ сыгранной позы".into());
        }
        Ok(Self { min, max })
    }

    pub(super) fn animated_view(self, preferred: Transform, aspect: f32) -> Transform {
        let corners = self.corners();
        let vertical = (FIELD_OF_VIEW * 0.5).tan();
        let view_from_parent = preferred.rotation.inverse();
        if corners.iter().all(|point| {
            let local = view_from_parent * (*point - preferred.translation);
            let edge = -local.z * vertical * PREFERRED_MARGIN;
            local.z < -0.1 && local.y.abs() <= edge && local.x.abs() <= edge * aspect
        }) {
            return preferred;
        }
        let center = (self.min + self.max) * 0.5;
        let distance = corners.into_iter().fold(0.0_f32, |distance, point| {
            let local = view_from_parent * (point - center);
            let vertical = vertical * FITTED_MARGIN;
            let needed = (local.y.abs() / vertical)
                .max(local.x.abs() / (vertical * aspect))
                .max(0.1);
            distance.max(local.z + needed)
        });
        Transform {
            translation: center + preferred.rotation * Vec3::Z * distance,
            ..preferred
        }
    }

    fn corners(self) -> [Vec3; 8] {
        let [x0, y0, z0] = self.min.to_array();
        let [x1, y1, z1] = self.max.to_array();
        [
            Vec3::new(x0, y0, z0),
            Vec3::new(x0, y0, z1),
            Vec3::new(x0, y1, z0),
            Vec3::new(x0, y1, z1),
            Vec3::new(x1, y0, z0),
            Vec3::new(x1, y0, z1),
            Vec3::new(x1, y1, z0),
            Vec3::new(x1, y1, z1),
        ]
    }
}
