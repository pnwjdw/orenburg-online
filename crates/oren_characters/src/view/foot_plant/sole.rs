//! Actual weighted sole geometry. Candidate evaluation never mutates the World.

use bevy::{
    gltf::GltfMaterialName,
    math::Affine3A,
    mesh::{
        PrimitiveTopology, VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use oren_shared::skins::SkinId;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

mod extract;

const MAX_MESHES: usize = 32;
const MAX_ENTITIES: usize = 512;
const MAX_VERTICES: usize = 100_000;
const MAX_TRIANGLES: usize = 40_000;
const MAX_PATCH_TRIANGLES: usize = 2048;
const MAX_OVERRIDES: usize = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SoleProvenance {
    pub skin_id: SkinId,
    pub model_path: String,
    pub sha256: String,
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub(super) enum SoleError {
    #[error("Sole assets are not ready")]
    Unavailable,
    #[error("Unsupported sole geometry: {0}")]
    Unsupported(&'static str),
    #[error("Sole cache no longer matches the active geometry")]
    Stale,
    #[error("Invalid sole trial pose: {0}")]
    InvalidPose(&'static str),
}

type Result<T> = std::result::Result<T, SoleError>;

#[derive(Clone, Copy, Debug)]
pub(super) struct SolePoint {
    pub mesh: Entity,
    pub vertex: u32,
    pub position: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SoleTriangle {
    pub mesh: Entity,
    pub triangle: u32,
    /// Indices into this SoleFoot's compact vertex array, never welded points.
    pub vertices: [usize; 3],
}

#[derive(Clone, Debug)]
pub(super) struct SoleFoot {
    pub vertices: Vec<SolePoint>,
    pub triangles: Vec<SoleTriangle>,
    /// Heel, two forefoot edges, toe. Every entry is an actual mesh vertex.
    pub landmarks: [Vec3; 4],
}

#[derive(Clone)]
struct Vertex {
    original: u32,
    position: Vec3,
    normal: Vec3,
    joints: [usize; 4],
    weights: [f32; 4],
    side: Option<usize>,
}

#[derive(Clone)]
struct MeshData {
    entity: Entity,
    handle: Handle<Mesh>,
    skin: SkinnedMesh,
    inverse_binds: Vec<Affine3A>,
    vertices: Vec<Vertex>,
    triangles: Vec<[usize; 3]>,
    fingerprint: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct VertexRef {
    mesh: usize,
    vertex: usize,
}

#[derive(Clone)]
struct Patch {
    vertices: Vec<VertexRef>,
    triangles: Vec<(usize, usize, [usize; 3])>,
    landmarks: [usize; 4],
}

#[derive(Clone)]
pub(super) struct SoleRig {
    model: Entity,
    provenance: SoleProvenance,
    meshes: Vec<MeshData>,
    patches: [Patch; 2],
    asset_ticks: [u32; 2],
    build_tick: u32,
    joint_names: Vec<String>,
}

/// The immutable World borrow makes every trial share the same validated assets.
pub(super) struct SoleFrame<'a> {
    rig: &'a SoleRig,
    world: &'a World,
}

fn fingerprint(mesh: &Mesh, binds: &SkinnedMeshInverseBindposes) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    hash.update((mesh.primitive_topology() as u32).to_le_bytes());
    for attribute in [Mesh::ATTRIBUTE_POSITION, Mesh::ATTRIBUTE_NORMAL] {
        let VertexAttributeValues::Float32x3(values) = mesh.attribute(attribute)? else {
            return None;
        };
        if values.len() > MAX_VERTICES {
            return None;
        }
        hash.update(values.len().to_le_bytes());
        for value in values.iter().flatten() {
            hash.update(value.to_le_bytes());
        }
    }
    let VertexAttributeValues::Uint16x4(joints) = mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)?
    else {
        return None;
    };
    let VertexAttributeValues::Float32x4(weights) = mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)?
    else {
        return None;
    };
    if joints.len() > MAX_VERTICES || weights.len() > MAX_VERTICES || binds.len() != 65 {
        return None;
    }
    hash.update(joints.len().to_le_bytes());
    for value in joints.iter().flatten() {
        hash.update(value.to_le_bytes());
    }
    hash.update(weights.len().to_le_bytes());
    for value in weights.iter().flatten() {
        hash.update(value.to_le_bytes());
    }
    if let Some(indices) = mesh.indices() {
        if indices.len() > MAX_TRIANGLES * 3 {
            return None;
        }
        hash.update([1]);
        hash.update(indices.len().to_le_bytes());
        for index in indices.iter() {
            hash.update(index.to_le_bytes());
        }
    } else {
        hash.update([0]);
    }
    for bind in binds.iter() {
        for value in bind.to_cols_array() {
            hash.update(value.to_le_bytes());
        }
    }
    Some(hash.finalize().into())
}

/// Everything a sole rig is built from: a build that failed for exactly these
/// inputs is not retried every frame (a refused patch rebuilt for 17 ms each
/// frame dragged the showcase down to 23 fps).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SoleKey {
    model: Entity,
    provenance: SoleProvenance,
    ticks: [u32; 2],
    worn: Vec<(Entity, AssetId<Mesh>)>,
}

/// Current inputs of the sole rig of `model`.
pub(super) fn sole_key(
    world: &World,
    model: Entity,
    provenance: &SoleProvenance,
) -> Option<SoleKey> {
    let ticks = asset_ticks(world)?;
    let mut worn: Vec<_> = sole_meshes(world, &descendants(world, model).ok()?)
        .into_iter()
        .filter_map(|entity| Some((entity, world.get::<Mesh3d>(entity)?.0.id())))
        .collect();
    worn.sort_by_key(|(entity, _)| *entity);
    Some(SoleKey {
        model,
        provenance: provenance.clone(),
        ticks,
        worn,
    })
}

/// The never-drawn barefoot contact sole of a skin (`Contact:barefoot`).
const CONTACT: &str = "Contact:";
const SHOES: &str = "Item:shoes/";

fn material(world: &World, entity: Entity) -> Option<&str> {
    world
        .get::<GltfMaterialName>(entity)
        .map(|name| name.0.as_str())
}

/// The skinned meshes the sole is read from: everything worn, and when no
/// shoes are worn the skin's contact sole under the bare feet. A bare
/// anatomical underside is no single convex sheet, so bare feet were never
/// fitted to the terrain.
fn sole_meshes(world: &World, entities: &[Entity]) -> Vec<Entity> {
    let skinned = |entity: Entity| {
        world.get::<Mesh3d>(entity).is_some() && world.get::<SkinnedMesh>(entity).is_some()
    };
    let shod = entities.iter().any(|entity| {
        skinned(*entity)
            && super::worn(world, *entity)
            && material(world, *entity).is_some_and(|name| name.starts_with(SHOES))
    });
    entities
        .iter()
        .copied()
        .filter(|entity| {
            skinned(*entity)
                && match material(world, *entity) {
                    Some(name) if name.starts_with(CONTACT) => !shod,
                    _ => super::worn(world, *entity),
                }
        })
        .collect()
}

fn asset_ticks(world: &World) -> Option<[u32; 2]> {
    Some([
        world
            .get_resource_ref::<Assets<Mesh>>()?
            .last_changed()
            .get(),
        world
            .get_resource_ref::<Assets<SkinnedMeshInverseBindposes>>()?
            .last_changed()
            .get(),
    ])
}

fn descendants(world: &World, model: Entity) -> Result<Vec<Entity>> {
    let mut result = Vec::new();
    let mut pending = vec![model];
    let mut seen = BTreeSet::new();
    while let Some(entity) = pending.pop() {
        if result.len() == MAX_ENTITIES || !seen.insert(entity) {
            return Err(SoleError::Unsupported("model hierarchy budget or cycle"));
        }
        if world.get_entity(entity).is_err() {
            return Err(SoleError::Unavailable);
        }
        result.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    Ok(result)
}

fn side(names: &[String], joints: [usize; 4], weights: [f32; 4]) -> Option<usize> {
    ["_l", "_r"].into_iter().position(|suffix| {
        joints
            .into_iter()
            .zip(weights)
            .filter(|(_, w)| *w > 0.0)
            .all(|(j, _)| {
                names.get(j).is_some_and(|name| {
                    name.ends_with(suffix)
                        && ["thigh", "calf", "foot", "ball", "toe"]
                            .iter()
                            .any(|prefix| name.starts_with(prefix))
                })
            })
    })
}

fn read_mesh(world: &World, entity: Entity, names: &[String]) -> Result<MeshData> {
    let handle = world
        .get::<Mesh3d>(entity)
        .ok_or(SoleError::Unavailable)?
        .0
        .clone();
    let skin = world
        .get::<SkinnedMesh>(entity)
        .ok_or(SoleError::Unavailable)?
        .clone();
    let meshes = world
        .get_resource::<Assets<Mesh>>()
        .ok_or(SoleError::Unavailable)?;
    let mesh = meshes.get(&handle).ok_or(SoleError::Unavailable)?;
    let binds = world
        .get_resource::<Assets<SkinnedMeshInverseBindposes>>()
        .and_then(|a| a.get(&skin.inverse_bindposes))
        .ok_or(SoleError::Unavailable)?;
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList
        || skin.joints.len() != 65
        || binds.len() != 65
    {
        return Err(SoleError::Unsupported("triangle/65-joint binding"));
    }
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return Err(SoleError::Unsupported("POSITION"));
    };
    let Some(VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL)
    else {
        return Err(SoleError::Unsupported("NORMAL"));
    };
    let Some(VertexAttributeValues::Uint16x4(joints)) = mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
    else {
        return Err(SoleError::Unsupported("JOINTS_0"));
    };
    let Some(VertexAttributeValues::Float32x4(weights)) =
        mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
    else {
        return Err(SoleError::Unsupported("WEIGHTS_0"));
    };
    if positions.is_empty()
        || positions.len() > MAX_VERTICES
        || [normals.len(), joints.len(), weights.len()]
            .into_iter()
            .any(|n| n != positions.len())
    {
        return Err(SoleError::Unsupported("vertex arrays/budget"));
    }
    let mut vertices = Vec::with_capacity(positions.len());
    for (index, (((p, n), j), w)) in positions
        .iter()
        .zip(normals)
        .zip(joints)
        .zip(weights)
        .enumerate()
    {
        let position = Vec3::from_array(*p);
        let normal = Vec3::from_array(*n);
        let js = j.map(usize::from);
        if !position.is_finite()
            || !normal.is_finite()
            || normal.length_squared() < 0.5
            || js.into_iter().any(|v| v >= 65)
            || w.iter().any(|v| !v.is_finite() || *v < 0.0)
            || (w.iter().sum::<f32>() - 1.0).abs() > 0.00001
        {
            return Err(SoleError::Unsupported("nonfinite/invalid vertex binding"));
        }
        vertices.push(Vertex {
            original: index as u32,
            position,
            normal: normal.normalize(),
            joints: js,
            weights: *w,
            side: side(names, js, *w),
        });
    }
    let indices: Vec<_> = mesh
        .indices()
        .map_or_else(|| (0..positions.len()).collect(), |i| i.iter().collect());
    if !indices.len().is_multiple_of(3)
        || indices.len() / 3 > MAX_TRIANGLES
        || indices.iter().any(|i| *i >= positions.len())
    {
        return Err(SoleError::Unsupported("triangle indices/budget"));
    }
    let triangles = indices.as_chunks::<3>().0.to_vec();
    let mut inverse_binds = Vec::with_capacity(65);
    for bind in binds.iter() {
        if !bind.is_finite() || bind.determinant().abs() < 1e-12 {
            return Err(SoleError::Unsupported("inverse bind"));
        }
        inverse_binds.push(Affine3A::from_mat4(*bind));
    }
    Ok(MeshData {
        entity,
        handle,
        skin,
        inverse_binds,
        vertices,
        triangles,
        fingerprint: fingerprint(mesh, binds)
            .ok_or(SoleError::Unsupported("geometry fingerprint"))?,
    })
}

impl SoleRig {
    pub(super) fn build(world: &World, model: Entity, provenance: &SoleProvenance) -> Result<Self> {
        if !provenance.model_path.starts_with("characters/skins/")
            || !provenance.model_path.ends_with(".glb")
            || provenance.model_path.contains("..")
            || provenance.sha256.len() != 64
            || !provenance.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(SoleError::Unsupported("verified skin provenance"));
        }
        let entities = sole_meshes(world, &descendants(world, model)?);
        let mut meshes = Vec::new();
        let mut names = Vec::new();
        for entity in entities {
            if meshes.len() == MAX_MESHES {
                return Err(SoleError::Unsupported("mesh budget"));
            }
            let skin = world
                .get::<SkinnedMesh>(entity)
                .ok_or(SoleError::Unavailable)?;
            let current_names: Vec<_> = skin
                .joints
                .iter()
                .map(|joint| {
                    world
                        .get::<Name>(*joint)
                        .map(|n| n.as_str().to_owned())
                        .ok_or(SoleError::Unsupported("joint names"))
                })
                .collect::<Result<_>>()?;
            if names.is_empty() {
                names = current_names;
            } else if names != current_names {
                return Err(SoleError::Unsupported("different joint maps"));
            }
            if names.iter().collect::<BTreeSet<_>>().len() != names.len()
                || skin
                    .joints
                    .iter()
                    .any(|joint| !super::descendant(world, *joint, model))
            {
                return Err(SoleError::Unsupported("foreign/duplicate joint"));
            }
            let data = read_mesh(world, entity, &names)?;
            if data
                .handle
                .path()
                .is_some_and(|path| path.path() != std::path::Path::new(&provenance.model_path))
            {
                return Err(SoleError::Unsupported(
                    "mesh handle has foreign source path",
                ));
            }
            if let Some(first) = meshes.first() {
                let first: &MeshData = first;
                if first.skin.joints != data.skin.joints
                    || first
                        .inverse_binds
                        .iter()
                        .zip(&data.inverse_binds)
                        .any(|(a, b)| {
                            a.to_cols_array()
                                .into_iter()
                                .zip(b.to_cols_array())
                                .any(|(x, y)| (x - y).abs() > 0.00001)
                        })
                {
                    return Err(SoleError::Unsupported(
                        "incompatible bind coordinate frames",
                    ));
                }
            }
            meshes.push(data);
        }
        if meshes.is_empty()
            || meshes.iter().map(|m| m.vertices.len()).sum::<usize>() > MAX_VERTICES
            || meshes.iter().map(|m| m.triangles.len()).sum::<usize>() > MAX_TRIANGLES
        {
            return Err(SoleError::Unsupported("empty/oversized model geometry"));
        }
        let mut patches = extract::patches(&meshes, &names)?;
        // Keep only the actual sole vertices after the one-time full-mesh audit.
        for (mesh_index, mesh) in meshes.iter_mut().enumerate() {
            let used: BTreeSet<_> = patches
                .iter()
                .flat_map(|p| &p.vertices)
                .filter(|v| v.mesh == mesh_index)
                .map(|v| v.vertex)
                .collect();
            let map: BTreeMap<_, _> = used
                .iter()
                .enumerate()
                .map(|(new, old)| (*old, new))
                .collect();
            mesh.vertices = used
                .into_iter()
                .map(|old| mesh.vertices[old].clone())
                .collect();
            mesh.triangles = Vec::new();
            for patch in &mut patches {
                for vertex in &mut patch.vertices {
                    if vertex.mesh == mesh_index {
                        vertex.vertex = map[&vertex.vertex];
                    }
                }
            }
        }
        Ok(Self {
            model,
            provenance: provenance.clone(),
            meshes,
            patches,
            asset_ticks: asset_ticks(world).ok_or(SoleError::Unavailable)?,
            build_tick: world.read_change_tick().get(),
            joint_names: names,
        })
    }

    pub(super) fn valid_for(
        &self,
        world: &World,
        model: Entity,
        provenance: &SoleProvenance,
    ) -> bool {
        if self.model != model
            || self.provenance != *provenance
            || asset_ticks(world) != Some(self.asset_ticks)
        {
            return false;
        }
        let Ok(entities) = descendants(world, model) else {
            return false;
        };
        let actual: BTreeSet<_> = sole_meshes(world, &entities).into_iter().collect();
        actual.len() == self.meshes.len()
            && self.meshes.iter().all(|cached| {
                actual.contains(&cached.entity)
                    && world
                        .get::<Mesh3d>(cached.entity)
                        .is_some_and(|mesh| mesh.0 == cached.handle)
                    && world.get::<SkinnedMesh>(cached.entity).is_some_and(|skin| {
                        skin.joints == cached.skin.joints
                            && skin.inverse_bindposes == cached.skin.inverse_bindposes
                    })
                    && cached
                        .skin
                        .joints
                        .iter()
                        .zip(&self.joint_names)
                        .all(|(joint, name)| {
                            super::descendant(world, *joint, model)
                                && world
                                    .get::<Name>(*joint)
                                    .is_some_and(|n| n.as_str() == name)
                        })
                    && (world.read_change_tick().get() != self.build_tick
                        || world
                            .get_resource::<Assets<Mesh>>()
                            .and_then(|a| a.get(&cached.handle))
                            .zip(
                                world
                                    .get_resource::<Assets<SkinnedMeshInverseBindposes>>()
                                    .and_then(|a| a.get(&cached.skin.inverse_bindposes)),
                            )
                            .and_then(|(mesh, binds)| fingerprint(mesh, binds))
                            == Some(cached.fingerprint))
            })
    }

    pub(super) fn prepare<'a>(&'a self, world: &'a World) -> Result<SoleFrame<'a>> {
        if !self.valid_for(world, self.model, &self.provenance) {
            return Err(SoleError::Stale);
        }
        Ok(SoleFrame { rig: self, world })
    }
}

impl SoleFrame<'_> {
    pub(super) fn evaluate(&self, overrides: &[(Entity, Transform)]) -> Result<[SoleFoot; 2]> {
        let world = self.world;
        let rig = self.rig;
        if overrides.len() > MAX_OVERRIDES {
            return Err(SoleError::InvalidPose("override budget"));
        }
        let mut unique = BTreeSet::new();
        for (entity, _) in overrides {
            if !unique.insert(*entity)
                || !super::descendant(world, *entity, rig.model)
                || !rig
                    .meshes
                    .iter()
                    .any(|mesh| mesh.skin.joints.contains(entity))
                || world.get::<Name>(*entity).is_none_or(|name| {
                    ![
                        "pelvis", "thigh_l", "calf_l", "foot_l", "thigh_r", "calf_r", "foot_r",
                    ]
                    .contains(&name.as_str())
                })
            {
                return Err(SoleError::InvalidPose("foreign/duplicate override"));
            }
        }
        let mut joint_worlds = BTreeMap::new();
        for mesh in &rig.meshes {
            for vertex in &mesh.vertices {
                for (index, weight) in vertex.joints.into_iter().zip(vertex.weights) {
                    if weight <= 0.0 {
                        continue;
                    }
                    let joint = mesh.skin.joints[index];
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        joint_worlds.entry(joint)
                    {
                        entry.insert(fresh_affine(world, joint, overrides)?);
                    }
                }
            }
        }
        let evaluate = |patch: &Patch| -> Result<SoleFoot> {
            let mut vertices = Vec::with_capacity(patch.vertices.len());
            for reference in &patch.vertices {
                let mesh = &rig.meshes[reference.mesh];
                let vertex = &mesh.vertices[reference.vertex];
                let mut position = Vec3::ZERO;
                for (joint, weight) in vertex.joints.into_iter().zip(vertex.weights) {
                    if weight <= 0.0 {
                        continue;
                    }
                    let matrix = joint_worlds[&mesh.skin.joints[joint]] * mesh.inverse_binds[joint];
                    position += matrix.transform_point3(vertex.position) * weight;
                }
                if !position.is_finite() {
                    return Err(SoleError::InvalidPose("nonfinite LBS"));
                }
                vertices.push(SolePoint {
                    mesh: mesh.entity,
                    vertex: vertex.original,
                    position,
                });
            }
            let landmarks = patch.landmarks.map(|index| vertices[index].position);
            let triangles = patch
                .triangles
                .iter()
                .map(|(mesh, triangle, indices)| SoleTriangle {
                    mesh: rig.meshes[*mesh].entity,
                    triangle: *triangle as u32,
                    vertices: *indices,
                })
                .collect();
            Ok(SoleFoot {
                vertices,
                triangles,
                landmarks,
            })
        };
        Ok([evaluate(&rig.patches[0])?, evaluate(&rig.patches[1])?])
    }
}

fn fresh_affine(
    world: &World,
    mut entity: Entity,
    overrides: &[(Entity, Transform)],
) -> Result<Affine3A> {
    let mut result = Affine3A::IDENTITY;
    for _ in 0..128 {
        let transform = overrides
            .iter()
            .find(|(candidate, _)| *candidate == entity)
            .map(|(_, t)| t)
            .or_else(|| world.get::<Transform>(entity))
            .ok_or(SoleError::InvalidPose("missing transform"))?;
        if !transform.translation.is_finite()
            || !transform.scale.is_finite()
            || transform.scale.min_element() <= 0.0
            || !transform.rotation.is_finite()
            || (transform.rotation.length_squared() - 1.0).abs() > 0.001
        {
            return Err(SoleError::InvalidPose("invalid local transform"));
        }
        result = transform.compute_affine() * result;
        if let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
        } else {
            return result
                .is_finite()
                .then_some(result)
                .ok_or(SoleError::InvalidPose("nonfinite affine"));
        }
    }
    Err(SoleError::InvalidPose("parent cycle/budget"))
}
