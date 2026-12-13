//! Weighted vertices of the authored shoes and finite support queries.

use super::{BindJoint, SurfaceScene};
use crate::view::{
    SurfaceQuery,
    foot_plant::{leg_rotation_arc, solve_two_bone},
};
use bevy::{
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use oren_shared::{SurfaceBox, SurfaceContact, SurfaceShape};
use std::collections::BTreeMap;

mod edge_fit;

#[derive(Clone, Copy)]
struct Influence {
    joint: usize,
    point_in_joint: Vec3,
    weight: f32,
}

struct Leg {
    chain: [usize; 3],
    sole: Vec<SolePoint>,
}

#[derive(Clone, Copy)]
struct SolePoint {
    bind_position: Vec3,
    influences: [Influence; 4],
}

const MAX_POINTS: usize = 4096;

fn support_box(shape: SurfaceShape, local_point: Vec3) -> Option<SurfaceBox> {
    if let Some(size) = shape.cuboid_size() {
        return Some(SurfaceBox {
            center: [0.0; 3],
            size,
        });
    }
    let top = |part: SurfaceBox| part.center[1] + part.size[1] * 0.5;
    // At the contact XZ, the highest piece owns the exposed upward face.
    let part = shape
        .boxes()
        .filter(|part| {
            (local_point.x - part.center[0]).abs() <= part.size[0] * 0.5
                && (local_point.z - part.center[2]).abs() <= part.size[2] * 0.5
        })
        .max_by(|left, right| top(*left).total_cmp(&top(*right)))?;
    ((local_point.y - top(part)).abs() <= 0.001).then_some(part)
}

impl Leg {
    fn points_in_world<'a>(&'a self, joints: &'a [Mat4; 32]) -> impl Iterator<Item = Vec3> + 'a {
        self.sole.iter().map(|vertex| {
            vertex
                .influences
                .iter()
                .map(|part| joints[part.joint].transform_point3(part.point_in_joint) * part.weight)
                .sum()
        })
    }

    fn compact_dense_surface(&mut self) {
        if self.sole.len() <= MAX_POINTS {
            return;
        }
        // Keep the lowest real vertex in each 5 mm cell. This changes the set of
        // support probes only. The original rendered geometry and weights remain intact.
        let mut cells = BTreeMap::<(i32, i32), SolePoint>::new();
        for sample in self.sole.drain(..) {
            let point = sample.bind_position;
            let cell = (
                (point.x * 200.0).floor() as i32,
                (point.z * 200.0).floor() as i32,
            );
            let lowest = cells.entry(cell).or_insert(sample);
            if point.y < lowest.bind_position.y {
                *lowest = sample;
            }
        }
        self.sole.extend(cells.into_values());
    }
}

pub(super) struct Feet {
    parents: [Option<usize>; 32],
    frame: Mat4,
    legs: [Leg; 2],
}

impl Feet {
    pub(super) fn read(
        world: &World,
        meshes: &[(Entity, Handle<Mesh>)],
        source_indices: &[Entity],
        entities: &[Entity; 32],
        joints: &[BindJoint],
        frame: Mat4,
    ) -> Result<Self, String> {
        let index = |name: &str| {
            joints
                .iter()
                .position(|bone| bone.name == name)
                .ok_or_else(|| format!("Нет сустава исходной стопы {name}"))
        };
        let foot_joints = [
            [index("-L-Foot")?, index("-L-Toe0")?],
            [index("-R-Foot")?, index("-R-Toe0")?],
        ];
        let mut legs = [
            Leg {
                chain: [index("-L-Thigh")?, index("-L-Calf")?, foot_joints[0][0]],
                sole: Vec::new(),
            },
            Leg {
                chain: [index("-R-Thigh")?, index("-R-Calf")?, foot_joints[1][0]],
                sole: Vec::new(),
            },
        ];
        let indices = source_indices
            .iter()
            .map(|entity| {
                entities
                    .iter()
                    .position(|id| id == entity)
                    .ok_or("Веса ссылаются на отсутствующую кость")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mesh_assets = world.resource::<Assets<Mesh>>();
        let pose_assets = world.resource::<Assets<SkinnedMeshInverseBindposes>>();
        for (entity, handle) in meshes {
            let mesh = mesh_assets.get(handle).ok_or("Нет меша для опоры")?;
            let skin = world.get::<SkinnedMesh>(*entity).ok_or("Нет весов меша")?;
            let inverse = pose_assets
                .get(&skin.inverse_bindposes)
                .ok_or("Нет обратной опорной позы")?;
            let (
                Some(VertexAttributeValues::Float32x3(positions)),
                Some(VertexAttributeValues::Uint16x4(ids)),
                Some(VertexAttributeValues::Float32x4(weights)),
            ) = (
                mesh.attribute(Mesh::ATTRIBUTE_POSITION),
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX),
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT),
            )
            else {
                return Err("Неполная исходная геометрия стопы".into());
            };
            if inverse.len() != 32 || positions.len() != weights.len() || ids.len() != weights.len()
            {
                return Err("Размер весов стопы не совпал с исходным GLB".into());
            }
            for ((position, ids), weights) in positions.iter().zip(ids).zip(weights) {
                if ids.iter().any(|&id| usize::from(id) >= 32)
                    || !Vec3::from_array(*position).is_finite()
                    || (weights.iter().sum::<f32>() - 1.0).abs() > 0.0001
                    || weights
                        .iter()
                        .any(|&weight| !weight.is_finite() || weight < 0.0)
                {
                    return Err("Повреждённые веса исходной стопы".into());
                }
                let ids = ids.map(usize::from);
                let weights_of_foot = |side: usize| {
                    ids.iter()
                        .zip(weights)
                        .filter(|&(&id, _)| foot_joints[side].contains(&indices[id]))
                        .map(|(_, weight)| *weight)
                        .sum::<f32>()
                };
                for (side, leg) in legs.iter_mut().enumerate() {
                    if weights_of_foot(side) < 0.5 {
                        continue;
                    }
                    let point = Vec3::from_array(*position);
                    leg.sole.push(SolePoint {
                        bind_position: point,
                        influences: std::array::from_fn(|i| Influence {
                            joint: indices[ids[i]],
                            point_in_joint: inverse[ids[i]].transform_point3(point),
                            weight: weights[i],
                        }),
                    });
                }
            }
        }
        for leg in &mut legs {
            leg.compact_dense_surface();
        }
        if legs
            .iter()
            .any(|leg| leg.sole.is_empty() || leg.sole.len() > MAX_POINTS)
        {
            return Err(format!(
                "Неизвестный состав взвешенных вершин исходной подошвы: {} слева, {} справа",
                legs[0].sole.len(),
                legs[1].sole.len()
            ));
        }
        Ok(Self {
            parents: std::array::from_fn(|i| joints[i].parent),
            frame,
            legs,
        })
    }

    fn evaluate(&self, pose: &[Mat4; 32]) -> [Mat4; 32] {
        let mut world = [Mat4::IDENTITY; 32];
        for (index, local) in pose.iter().enumerate() {
            let parent = self.parents[index].map_or(self.frame, |parent| world[parent]);
            world[index] = parent * *local;
        }
        world
    }

    pub(super) fn correct(
        &self,
        pose: &mut [Mat4; 32],
        world_from_native: Mat4,
        surfaces: &SurfaceScene,
        support: SurfaceContact,
        inset_weight: f32,
    ) {
        let Some(surface) = surfaces.surface(support.key) else {
            return;
        };
        let source = world_from_native.inverse();
        for _ in 0..3 {
            let mut changed = false;
            let evaluated = self.evaluate(pose);
            let in_world = evaluated.map(|joint| world_from_native * joint);
            for leg in &self.legs {
                let depth = leg
                    .points_in_world(&in_world)
                    .map(|point| {
                        if let Ok(SurfaceQuery::Hit(hit)) =
                            surfaces.query(point + Vec3::Y * 0.38, Vec3::NEG_Y, 0.78, 0.7)
                        {
                            hit.point.y - point.y
                        } else {
                            0.0
                        }
                    })
                    .fold(0.0, f32::max);
                if depth > 0.0002 {
                    let delta = source.transform_vector3(Vec3::Y * depth.min(0.25));
                    changed |= self.shift_leg(pose, leg.chain, &evaluated, delta);
                }
            }
            if !changed {
                break;
            }
        }
        if inset_weight <= 0.0 || support.local_normal[1] < 0.9999 {
            return;
        }
        let Some(part) = support_box(surface.shape, Vec3::from_array(support.local_point)) else {
            return;
        };
        let rotation = Quat::from_array(surface.pose.rotation);
        let Some(top) = edge_fit::TopFace::new(
            Vec3::from_array(surface.pose.position) + rotation * Vec3::from_array(part.center),
            Vec3::from_array(part.size) * 0.5,
            rotation,
        ) else {
            return;
        };
        let mut in_world = self.evaluate(pose).map(|joint| world_from_native * joint);
        for leg in &self.legs {
            if !top.has_overhang(leg.points_in_world(&in_world)) {
                continue;
            }
            let fitted = top.fit(
                *pose,
                |candidate| {
                    let in_world = self
                        .evaluate(candidate)
                        .map(|joint| world_from_native * joint);
                    leg.points_in_world(&in_world).collect()
                },
                |point| {
                    matches!(
                        surfaces.query(point + Vec3::Y * 0.38, Vec3::NEG_Y, 0.78, 0.7),
                        Ok(SurfaceQuery::Hit(hit))
                            if hit.key == support.key
                                && hit.local_normal.y > 0.9999
                                && support_box(surface.shape, hit.local_point) == Some(part)
                    )
                },
                |candidate, delta| {
                    let evaluated = self.evaluate(candidate);
                    self.shift_leg(
                        candidate,
                        leg.chain,
                        &evaluated,
                        source.transform_vector3(delta),
                    )
                },
            );
            if let Some(fitted) = fitted {
                for joint in leg.chain {
                    let (scale, authored, translation) =
                        pose[joint].to_scale_rotation_translation();
                    let rotation = fitted[joint].to_scale_rotation_translation().1;
                    pose[joint] = Mat4::from_scale_rotation_translation(
                        scale,
                        authored.slerp(rotation, inset_weight),
                        translation,
                    );
                }
                in_world = self.evaluate(pose).map(|joint| world_from_native * joint);
            }
        }
    }

    fn shift_leg(
        &self,
        pose: &mut [Mat4; 32],
        chain: [usize; 3],
        evaluated: &[Mat4; 32],
        delta: Vec3,
    ) -> bool {
        let [upper, lower, foot] = chain;
        let [hip, knee, ankle] = chain.map(|i| evaluated[i].w_axis.truncate());
        let Some(result) = solve_two_bone(hip, knee, ankle, ankle + delta, Vec3::X, None) else {
            return false;
        };
        let [from_hip, to_knee, from_knee, to_ankle] = [
            knee - hip,
            result.knee - hip,
            ankle - knee,
            result.ankle - result.knee,
        ]
        .map(Vec3::normalize_or_zero);
        let hip_delta = leg_rotation_arc(from_hip, to_knee);
        let knee_delta = leg_rotation_arc(hip_delta * from_knee, to_ankle);
        let orientation = |matrix: Mat4| matrix.to_scale_rotation_translation().1.normalize();
        let hip_world = hip_delta * orientation(evaluated[upper]);
        let knee_world = knee_delta * hip_delta * orientation(evaluated[lower]);
        let parent_world = self.parents[upper].map_or(self.frame, |id| evaluated[id]);
        let angles = [
            orientation(parent_world).inverse() * hip_world,
            hip_world.inverse() * knee_world,
            knee_world.inverse() * orientation(evaluated[foot]),
        ];
        for (joint, angle) in chain.into_iter().zip(angles) {
            let (scale, _, translation) = pose[joint].to_scale_rotation_translation();
            pose[joint] =
                Mat4::from_scale_rotation_translation(scale, angle.normalize(), translation);
        }
        true
    }
}
