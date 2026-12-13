//! Classify indices for the local first-person view of a prepared skinned mesh.
//!
//! A vertex belongs to the head when strictly more than half of its total skin
//! weight comes from the actual Head joint or its descendants. Remove only
//! triangles with three such vertices. A triangle that straddles the neck is
//! retained in full, keeping the authored boundary, normals and UVs intact.
//! The caller owns any narrower neck clipping and separate rigid attachments.

use bevy::{
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues, skinning::SkinnedMesh},
    prelude::*,
};

#[derive(Debug)]
pub(super) enum FirstPersonIndices {
    /// Decide visibility from the rigid mesh's actual attachment instead.
    Unskinned,
    /// Use the original mesh and index buffer.
    Unchanged,
    /// The complete primitive belongs to the head.
    HeadOnly,
    /// Create a render variant by cloning the source and replacing only indices.
    BodyOnly(Indices),
}

pub(super) fn first_person_indices(
    world: &World,
    mesh: &Mesh,
    skin: Option<&SkinnedMesh>,
) -> Result<FirstPersonIndices, &'static str> {
    indices_for_view(world, mesh, skin, false)
}

pub(super) fn rear_cabin_indices(
    world: &World,
    mesh: &Mesh,
    skin: Option<&SkinnedMesh>,
) -> Result<FirstPersonIndices, &'static str> {
    indices_for_view(world, mesh, skin, true)
}

fn indices_for_view(
    world: &World,
    mesh: &Mesh,
    skin: Option<&SkinnedMesh>,
    rear_cabin: bool,
) -> Result<FirstPersonIndices, &'static str> {
    let joints = mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX);
    let weights = mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT);
    let Some(skin) = skin else {
        return if joints.is_none() && weights.is_none() {
            Ok(FirstPersonIndices::Unskinned)
        } else {
            Err("joint attributes have no skin")
        };
    };
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return Err("skinned mesh is not a triangle list");
    }
    let (
        Some(VertexAttributeValues::Float32x3(positions)),
        Some(VertexAttributeValues::Uint16x4(joints)),
        Some(VertexAttributeValues::Float32x4(weights)),
    ) = (mesh.attribute(Mesh::ATTRIBUTE_POSITION), joints, weights)
    else {
        return Err("incomplete skinned vertex attributes");
    };
    if positions.len() != joints.len() || positions.len() != weights.len() {
        return Err("skinned vertex arrays differ in length");
    }
    let mut head_joints = head_membership(world, &skin.joints)?;
    if rear_cabin {
        let mut upper_spine = skin.joints.iter().enumerate().filter(|&(_, joint)| {
            world
                .get::<Name>(*joint)
                .is_some_and(|name| name.as_str() == "-Spine1")
        });
        let (index, _) = upper_spine
            .next()
            .ok_or("rear cabin mask lacks its authored Spine1")?;
        if upper_spine.next().is_some() {
            return Err("rear cabin mask has multiple authored Spine1 joints");
        }
        // Include only this authored joint. Traversing its descendants would hide the hands.
        head_joints[index] = true;
    }
    let head_vertices = joints
        .iter()
        .zip(weights)
        .map(|(joints, weights)| {
            let mut total = 0.0;
            let mut head = 0.0;
            for (&joint, &weight) in joints.iter().zip(weights) {
                if !weight.is_finite() || weight < 0.0 {
                    return Err("invalid skin weight");
                }
                let member = head_joints
                    .get(usize::from(joint))
                    .ok_or("skin weight refers to a foreign joint")?;
                total += weight;
                if *member {
                    head += weight;
                }
            }
            if total <= 0.0 || !total.is_finite() {
                return Err("invalid total skin weight");
            }
            Ok(head > total * 0.5)
        })
        .collect::<Result<Vec<_>, _>>()?;
    match mesh.indices() {
        Some(Indices::U16(indices)) => filter(indices, &head_vertices, Indices::U16),
        Some(Indices::U32(indices)) => filter(indices, &head_vertices, Indices::U32),
        None => Err("skinned triangle list has no index buffer"),
    }
}

fn head_membership(world: &World, joints: &[Entity]) -> Result<Vec<bool>, &'static str> {
    let mut heads = joints.iter().copied().filter(|&entity| {
        matches!(
            world.get::<Name>(entity).map(Name::as_str),
            Some("Head" | "-Head")
        )
    });
    let head = heads.next().ok_or("skinned model lacks a Head joint")?;
    if heads.next().is_some() {
        return Err("skinned model has multiple Head joints");
    }

    joints
        .iter()
        .map(|&joint| {
            let mut entity = joint;
            for _ in 0..128 {
                if world.get_entity(entity).is_err() {
                    return Err("joint hierarchy refers to a stale entity");
                }
                if entity == head {
                    return Ok(true);
                }
                let Some(parent) = world.get::<ChildOf>(entity) else {
                    return Ok(false);
                };
                entity = parent.parent();
            }
            Err("joint hierarchy exceeds its depth limit")
        })
        .collect()
}

fn filter<T: Copy + Into<u32>>(
    indices: &[T],
    head: &[bool],
    make_indices: impl FnOnce(Vec<T>) -> Indices,
) -> Result<FirstPersonIndices, &'static str> {
    let (triangles, trailing) = indices.as_chunks::<3>();
    if triangles.is_empty() || !trailing.is_empty() {
        return Err("invalid triangle indices");
    }
    let mut retained = Vec::with_capacity(indices.len());
    for triangle in triangles {
        let [a, b, c] = triangle.map(|index| {
            let index: u32 = index.into();
            head.get(index as usize).copied()
        });
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            return Err("triangle refers to a missing vertex");
        };
        if !(a && b && c) {
            retained.extend_from_slice(triangle);
        }
    }
    if retained.len() == indices.len() {
        Ok(FirstPersonIndices::Unchanged)
    } else if retained.is_empty() {
        Ok(FirstPersonIndices::HeadOnly)
    } else {
        Ok(FirstPersonIndices::BodyOnly(make_indices(retained)))
    }
}
