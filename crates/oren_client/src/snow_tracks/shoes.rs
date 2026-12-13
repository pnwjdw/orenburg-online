//! Read actual shoe vertices after animation, IK and native retargeting.
//! Native supplied characters deliberately have no FootPlant component.
use bevy::{
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};

#[derive(Clone, Copy)]
struct Vertex {
    position: Vec3,
    joints: [u16; 4],
    weights: [f32; 4],
    side: usize,
}

struct Part {
    entity: Entity,
    mesh: AssetId<Mesh>,
    vertices: Vec<Vertex>,
}

fn foot(name: &str) -> Option<usize> {
    match name {
        "foot_l" | "ball_l" | "ball_leaf_l" | "-L-Foot" | "-L-Toe0" => Some(0),
        "foot_r" | "ball_r" | "ball_leaf_r" | "-R-Foot" | "-R-Toe0" => Some(1),
        _ => None,
    }
}

impl Part {
    fn build(world: &World, entity: Entity) -> Option<Self> {
        let handle = &world.get::<Mesh3d>(entity)?.0;
        let skin = world.get::<SkinnedMesh>(entity)?;
        if skin.joints.len() > 128 {
            return None;
        }
        let sides: Vec<_> = skin
            .joints
            .iter()
            .map(|&id| world.get::<Name>(id).and_then(|n| foot(n.as_str())))
            .collect();
        if sides.iter().all(Option::is_none) {
            return None;
        }
        let mesh = world.get_resource::<Assets<Mesh>>()?.get(handle)?;
        let (
            Some(VertexAttributeValues::Float32x3(positions)),
            Some(VertexAttributeValues::Uint16x4(joints)),
            Some(VertexAttributeValues::Float32x4(weights)),
        ) = (
            mesh.attribute(Mesh::ATTRIBUTE_POSITION),
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX),
            mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT),
        )
        else {
            return None;
        };
        if positions.len() > 160_000 {
            return None;
        }
        let mut used = vec![mesh.indices().is_none(); positions.len()];
        if let Some(indices) = mesh.indices() {
            for i in indices.iter() {
                *used.get_mut(i)? = true;
            }
        }
        let mut vertices = Vec::new();
        for (i, &joints) in joints.iter().enumerate() {
            if !*used.get(i)? {
                continue;
            }
            let weights = *weights.get(i)?;
            let mut influences = [0.; 2];
            for (&j, &w) in joints.iter().zip(&weights) {
                if let Some(side) = *sides.get(usize::from(j))? {
                    influences[side] += w;
                }
            }
            if let Some(side) = influences.iter().position(|&w| w > 0.5) {
                vertices.push(Vertex {
                    position: Vec3::from_array(*positions.get(i)?),
                    joints,
                    weights,
                    side,
                });
            }
        }
        (!vertices.is_empty()).then_some(Self {
            entity,
            mesh: handle.id(),
            vertices,
        })
    }

    fn sample(&self, world: &World, feet: &mut [Sole; 2], axis: Vec3, up: Vec3) -> Option<()> {
        if world.get::<Visibility>(self.entity) == Some(&Visibility::Hidden) {
            return Some(());
        }
        let skin = world.get::<SkinnedMesh>(self.entity)?;
        let inverse = world
            .get_resource::<Assets<SkinnedMeshInverseBindposes>>()?
            .get(&skin.inverse_bindposes)?;
        let mut scratch = [Mat4::IDENTITY; 128];
        let matrices = scratch.get_mut(..skin.joints.len().min(inverse.len()))?;
        for (out, (&joint, bind)) in matrices
            .iter_mut()
            .zip(skin.joints.iter().zip(inverse.iter()))
        {
            *out = world.get::<GlobalTransform>(joint)?.to_matrix() * *bind;
        }
        for vertex in &self.vertices {
            let mut point = Vec3::ZERO;
            for (&j, &w) in vertex.joints.iter().zip(&vertex.weights) {
                if w > 0. {
                    point += matrices
                        .get(usize::from(j))?
                        .transform_point3(vertex.position)
                        * w;
                }
            }
            if point.is_finite() {
                feet[vertex.side].add(point, axis, up);
            }
        }
        Some(())
    }
}

pub(super) struct Shoes {
    pub model: Entity,
    parts: Vec<Part>,
    pub sampled: f64,
}

impl Shoes {
    pub(super) fn load(world: &World, model: Entity, now: f64) -> Self {
        let mut queue = vec![model];
        let mut parts = Vec::new();
        let mut remaining = 512;
        while let Some(entity) = queue.pop() {
            if remaining == 0 || parts.len() >= 32 {
                break;
            }
            remaining -= 1;
            if let Some(children) = world.get::<Children>(entity) {
                queue.extend(children.iter());
            }
            if let Some(part) = Part::build(world, entity) {
                parts.push(part);
            }
        }
        Self {
            model,
            parts,
            sampled: now,
        }
    }

    pub(super) fn current(&self, world: &World, model: Entity, now: f64) -> bool {
        self.model == model
            && (!self.parts.is_empty() || now - self.sampled < 1.)
            && self.parts.iter().all(|p| {
                world
                    .get::<Mesh3d>(p.entity)
                    .is_some_and(|mesh| mesh.0.id() == p.mesh)
            })
    }

    pub(super) fn measure(&self, world: &World, axis: Vec3, up: Vec3) -> [Option<Vec3>; 2] {
        let mut feet = [Sole::default(); 2];
        for part in &self.parts {
            if part.sample(world, &mut feet, axis, up).is_none() {
                return [None; 2];
            }
        }
        feet.map(|side| side.point(axis, up))
    }
}

#[derive(Clone, Copy)]
struct Sole {
    bottom: Vec3,
    low: Vec2,
    high: Vec2,
}

impl Default for Sole {
    fn default() -> Self {
        Self {
            bottom: Vec3::ZERO,
            low: Vec2::splat(f32::INFINITY),
            high: Vec2::splat(f32::NEG_INFINITY),
        }
    }
}

impl Sole {
    fn add(&mut self, point: Vec3, axis: Vec3, up: Vec3) {
        if !self.low.is_finite() || point.dot(up) < self.bottom.dot(up) {
            self.bottom = point;
        }
        let local = Vec2::new(point.dot(axis), point.dot(axis.cross(up)));
        self.low = self.low.min(local);
        self.high = self.high.max(local);
    }

    fn point(self, axis: Vec3, up: Vec3) -> Option<Vec3> {
        if !self.low.is_finite() {
            return None;
        }
        let centre = (self.low + self.high) * 0.5;
        let side = axis.cross(up);
        // Place the heel/toe around the real weighted shoe footprint while
        // retaining the actual lowest support-plane distance.
        Some(
            self.bottom
                + axis * (centre.x - self.bottom.dot(axis))
                + side * (centre.y - self.bottom.dot(side)),
        )
    }
}
