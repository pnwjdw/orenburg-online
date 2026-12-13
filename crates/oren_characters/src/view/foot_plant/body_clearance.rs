//! Full skinned-surface clearance on an authoritative, nearly horizontal support.

use super::{FootPlant, descendant};
use bevy::{
    math::Affine3A,
    mesh::{
        VertexAttributeValues,
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    prelude::*,
};
use oren_shared::{GroundSupport, Validate};
use serde::Serialize;
use std::sync::Arc;

const CLEARANCE_M: f32 = 0.001;
// Small planar inclinations use their actual normal; ramps and terrain remain
// outside this bounded body-contact correction.
const MIN_SUPPORT_UP: f32 = 0.995;
const MAX_MESHES: usize = 32;
const MAX_VERTICES: usize = 1_000_000;
const MAX_JOINTS: usize = 256;

/// Measurements of the actual skinned surface before and after visual clearance.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct BodyClearance {
    /// All active-model meshes and their skinning inputs could be evaluated.
    pub available: bool,
    /// Total number of evaluated vertices, including clothing and other details.
    pub vertices: usize,
    /// Authoritative world support plane used for this correction.
    pub support_point_world: [f32; 3],
    /// Unit world normal of that plane; terrain placement is a separate system.
    pub support_normal_world: [f32; 3],
    /// Lowest surface point after authored posing and foot IK, before body lift.
    pub raw_minimum_world: [f32; 3],
    /// Lowest actual surface point after all visual corrections.
    pub corrected_minimum_world: [f32; 3],
    /// Signed normal distance of the original surface from its support.
    pub raw_distance_m: f32,
    /// Signed normal distance of the final surface from its support.
    pub corrected_distance_m: f32,
    /// Applied upward world translation of the pelvis subtree.
    pub lift_m: f32,
    /// Clearance could not be achieved within the combined displacement bound.
    pub limited: bool,
}

#[derive(Clone)]
struct BodyMesh {
    entity: Entity,
    mesh: Handle<Mesh>,
    skin: SkinnedMesh,
    movable: Vec<bool>,
}

/// Only descriptors are cached. Vertex buffers remain shared Bevy assets.
pub(super) struct BodyRig {
    model: Entity,
    pelvis: Entity,
    meshes: Vec<BodyMesh>,
}

pub(super) struct Context {
    pub model: Option<Entity>,
    pub pelvis: Option<Entity>,
    pub support: Option<GroundSupport>,
    pub grounded: bool,
    pub rolling: bool,
    pub contacts_free: bool,
    pub maximum: f32,
    pub extra_limit: f32,
    pub recovery_step: f32,
}

#[derive(Clone, Copy)]
struct Surface {
    vertices: usize,
    minimum: Vec3,
    distance: f32,
}

/// Build exact current world matrices without using previous-frame globals.
fn fresh_affine(world: &World, mut entity: Entity) -> Option<Affine3A> {
    let mut result = Affine3A::IDENTITY;
    for _ in 0..128 {
        let local = world.get::<Transform>(entity)?;
        if !local.translation.is_finite()
            || !local.scale.is_finite()
            || local.scale.min_element() <= 0.0
            || !local.rotation.is_finite()
            || (local.rotation.length_squared() - 1.0).abs() > 0.001
        {
            return None;
        }
        result = local.compute_affine() * result;
        if let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
        } else {
            return result.is_finite().then_some(result);
        }
    }
    None
}

impl BodyRig {
    /// Currently worn skinned meshes of the model (changes when clothes change).
    fn worn_count(&self, world: &World) -> usize {
        let mut count = 0;
        let mut pending = vec![self.model];
        while let Some(entity) = pending.pop() {
            if world.get::<Mesh3d>(entity).is_some()
                && world.get::<SkinnedMesh>(entity).is_some()
                && super::worn(world, entity)
            {
                count += 1;
            }
            if let Some(children) = world.get::<Children>(entity) {
                pending.extend(children.iter());
            }
        }
        count
    }

    fn build(world: &mut World, model: Entity, pelvis: Entity) -> Option<Self> {
        let mut meshes = Vec::new();
        for (entity, mesh, skin) in world.query::<(Entity, &Mesh3d, &SkinnedMesh)>().iter(world) {
            // Items in the wardrobe that are not worn are hidden and have no surface.
            if !descendant(world, entity, model) || !super::worn(world, entity) {
                continue;
            }
            if meshes.len() == MAX_MESHES
                || skin.joints.is_empty()
                || skin.joints.len() > MAX_JOINTS
            {
                return None;
            }
            meshes.push(BodyMesh {
                entity,
                mesh: mesh.0.clone(),
                movable: skin
                    .joints
                    .iter()
                    .map(|joint| descendant(world, *joint, pelvis))
                    .collect(),
                skin: skin.clone(),
            });
        }
        (!meshes.is_empty()).then_some(Self {
            model,
            pelvis,
            meshes,
        })
    }

    fn surface(&self, world: &World, support: GroundSupport) -> Option<Surface> {
        let meshes = world.get_resource::<Assets<Mesh>>()?;
        let inverse_binds = world.get_resource::<Assets<SkinnedMeshInverseBindposes>>()?;
        let point = Vec3::from_array(support.point);
        let normal = Vec3::from_array(support.normal);
        let mut result = Surface {
            vertices: 0,
            minimum: Vec3::ZERO,
            distance: f32::INFINITY,
        };
        for descriptor in &self.meshes {
            let mesh_component = world.get::<Mesh3d>(descriptor.entity)?;
            let skin_component = world.get::<SkinnedMesh>(descriptor.entity)?;
            if mesh_component.0 != descriptor.mesh
                || skin_component.inverse_bindposes != descriptor.skin.inverse_bindposes
                || skin_component.joints != descriptor.skin.joints
            {
                return None;
            }
            let mesh = meshes.get(&descriptor.mesh)?;
            let inverse = inverse_binds.get(&descriptor.skin.inverse_bindposes)?;
            if inverse.len() != descriptor.skin.joints.len() {
                return None;
            }
            let VertexAttributeValues::Float32x3(positions) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)?
            else {
                return None;
            };
            let VertexAttributeValues::Uint16x4(joints) =
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_INDEX)?
            else {
                return None;
            };
            let VertexAttributeValues::Float32x4(weights) =
                mesh.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)?
            else {
                return None;
            };
            if positions.len() != joints.len() || positions.len() != weights.len() {
                return None;
            }
            result.vertices = result.vertices.checked_add(positions.len())?;
            if result.vertices > MAX_VERTICES {
                return None;
            }
            let matrices: Vec<_> = descriptor
                .skin
                .joints
                .iter()
                .zip(inverse.iter())
                .map(|(joint, inverse)| {
                    if !inverse.is_finite() {
                        return None;
                    }
                    Some(fresh_affine(world, *joint)? * Affine3A::from_mat4(*inverse))
                })
                .collect::<Option<_>>()?;
            for ((position, joints), weights) in positions.iter().zip(joints).zip(weights) {
                let source = Vec3::from_array(*position);
                if !source.is_finite()
                    || weights
                        .iter()
                        .any(|weight| !weight.is_finite() || *weight < 0.0)
                    || (weights.iter().sum::<f32>() - 1.0).abs() > 0.0001
                {
                    return None;
                }
                let mut posed = Vec3::ZERO;
                for (&joint, &weight) in joints.iter().zip(weights) {
                    if weight == 0.0 {
                        continue;
                    }
                    let joint = usize::from(joint);
                    // Moving one common parent is exact only when every positive
                    // influence belongs to that subtree; never assume joint zero.
                    if !descriptor.movable.get(joint).copied()? {
                        return None;
                    }
                    posed += matrices.get(joint)?.transform_point3(source) * weight;
                }
                if !posed.is_finite() {
                    return None;
                }
                let distance = normal.dot(posed - point);
                if distance < result.distance {
                    result.minimum = posed;
                    result.distance = distance;
                }
            }
        }
        (result.vertices > 0 && result.distance.is_finite()).then_some(result)
    }
}

fn available_lift(shift: Vec3, maximum: f32) -> f32 {
    let vertical_squared = maximum * maximum - shift.x * shift.x - shift.z * shift.z;
    (vertical_squared.max(0.0).sqrt() - shift.y).max(0.0)
}

pub(super) fn apply(world: &mut World, state: &mut FootPlant, context: Context) {
    state.body_clearance = None;
    let plane = context.support.filter(|support| {
        context.grounded
            && context.rolling
            && context.contacts_free
            && support.validate().is_ok()
            && support.normal[1] >= MIN_SUPPORT_UP
    });
    if plane.is_none() && state.body_lift <= 0.000001 {
        state.body_lift = 0.0;
        return;
    }
    let (Some(model), Some(pelvis)) = (context.model, context.pelvis) else {
        state.body_lift = 0.0;
        return;
    };
    let mut required = 0.0;
    if let Some(plane) = plane {
        let mut diagnostic = BodyClearance {
            support_point_world: plane.point,
            support_normal_world: plane.normal,
            limited: true,
            ..Default::default()
        };
        if state.body_rig.as_ref().is_none_or(|rig| {
            rig.model != model
                || rig.pelvis != pelvis
                || rig
                    .meshes
                    .iter()
                    .any(|mesh| !super::worn(world, mesh.entity))
                || rig.worn_count(world) != rig.meshes.len()
        }) {
            state.body_rig = BodyRig::build(world, model, pelvis).map(Arc::new);
        }
        if let Some(surface) = state
            .body_rig
            .as_ref()
            .and_then(|rig| rig.surface(world, plane))
        {
            diagnostic.available = true;
            diagnostic.vertices = surface.vertices;
            diagnostic.raw_minimum_world = surface.minimum.to_array();
            diagnostic.corrected_minimum_world = surface.minimum.to_array();
            diagnostic.raw_distance_m = surface.distance;
            diagnostic.corrected_distance_m = surface.distance;
            required = ((CLEARANCE_M - surface.distance) / plane.normal[1]).max(0.0);
            diagnostic.limited = false;
        } else {
            // A changed handle/rig is rebuilt on the next frame, never trusted
            // after a model handoff or asset replacement.
            state.body_rig = None;
        }
        state.body_clearance = Some(diagnostic);
    }
    let desired = required.max((state.body_lift - context.recovery_step).max(0.0));
    let capacity =
        available_lift(state.pelvis_shift, context.maximum).min(context.extra_limit.max(0.0));
    let lift = desired.min(capacity);
    state.body_lift = 0.0;
    if lift > 0.000001 {
        let translation = world
            .get::<ChildOf>(pelvis)
            .and_then(|parent| fresh_affine(world, parent.parent()))
            .map(|parent| parent.inverse().transform_vector3(Vec3::Y * lift))
            .filter(|delta| delta.is_finite());
        if let Some(delta) = translation
            && let Some(mut local) = world.get_mut::<Transform>(pelvis)
        {
            local.translation += delta;
            state.body_lift = lift;
            state.pelvis_shift += Vec3::Y * lift;
            state.pelvis_offset = (-state.pelvis_shift.y).max(0.0);
        }
    }
    if let Some(diagnostic) = &mut state.body_clearance {
        diagnostic.lift_m = state.body_lift;
        diagnostic.limited |= state.body_lift + 0.00001 < required;
    }
}

/// Called after any contact-preserving leg solve, so diagnostics describe the final pose.
pub(super) fn finish(world: &World, state: &mut FootPlant) {
    let Some(mut diagnostic) = state.body_clearance else {
        return;
    };
    let support = GroundSupport {
        surface: None,
        point: diagnostic.support_point_world,
        normal: diagnostic.support_normal_world,
    };
    if let Some(surface) = state
        .body_rig
        .as_ref()
        .and_then(|rig| rig.surface(world, support))
    {
        diagnostic.corrected_minimum_world = surface.minimum.to_array();
        diagnostic.corrected_distance_m = surface.distance;
        diagnostic.limited |= surface.distance < CLEARANCE_M - 0.00001;
    } else {
        diagnostic.available = false;
        diagnostic.limited = true;
    }
    state.body_clearance = Some(diagnostic);
}
