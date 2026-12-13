//! Local first-person draw overrides for the ordinary single gameplay camera.

use super::{
    CharacterVisual,
    accessories::AccessoryMeshPart,
    first_person_mask::{FirstPersonIndices, first_person_indices, rear_cabin_indices},
};
use bevy::{
    asset::{AssetEvent, AssetEventSystems, AssetId},
    camera::visibility::{RenderLayers, VisibilitySystems},
    ecs::message::MessageCursor,
    mesh::skinning::SkinnedMesh,
    prelude::*,
    transform::TransformSystems,
};
use oren_shared::NetId;
use std::collections::{BTreeMap, BTreeSet};

/// A specific prepared model and its CPU-published render mesh handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedFirstPersonBody {
    owner: NetId,
    model: Entity,
    meshes: Vec<AssetId<Mesh>>,
    rear_cabin: bool,
}

impl PreparedFirstPersonBody {
    /// Ask the renderer to verify these meshes for the current render device.
    pub fn meshes(&self) -> &[AssetId<Mesh>] {
        &self.meshes
    }
}

/// Feed the local character only while the ordinary eye camera is requested.
#[derive(Default, Resource)]
pub struct FirstPersonBodyView {
    owner: Option<NetId>,
    approved: Option<PreparedFirstPersonBody>,
    approved_rear: Option<PreparedFirstPersonBody>,
    prepared: Option<PreparedFirstPersonBody>,
    prepared_rear: Option<PreparedFirstPersonBody>,
    rear_requested: Option<bool>,
    applied: Option<NetId>,
    previous_applied: Option<(NetId, Entity, bool)>,
}

impl FirstPersonBodyView {
    /// Submit an approval only after the renderer verifies that exact preparation.
    pub fn request(&mut self, owner: Option<NetId>, approved: Option<PreparedFirstPersonBody>) {
        self.request_with_rear(owner, None, approved, None);
    }

    /// Enable a verified cabin alternative and submit each independently confirmed upload.
    pub fn request_with_rear(
        &mut self,
        owner: Option<NetId>,
        rear_requested: Option<bool>,
        approved: Option<PreparedFirstPersonBody>,
        approved_rear: Option<PreparedFirstPersonBody>,
    ) {
        self.owner = owner;
        self.approved = approved;
        self.approved_rear = approved_rear;
        self.rear_requested = rear_requested;
    }

    /// Preparation for the visible mask, or the ordinary one while waiting.
    pub fn prepared_for(&self, owner: NetId) -> Option<&PreparedFirstPersonBody> {
        if self.applied_rear_for(owner) {
            self.rear_prepared_for(owner)
        } else {
            self.front_prepared_for(owner)
        }
    }

    /// CPU preparation of the ordinary head mask.
    pub fn front_prepared_for(&self, owner: NetId) -> Option<&PreparedFirstPersonBody> {
        self.prepared
            .as_ref()
            .filter(|prepared| prepared.owner == owner)
    }

    /// CPU preparation of the exact native rear cabin variant.
    pub fn rear_prepared_for(&self, owner: NetId) -> Option<&PreparedFirstPersonBody> {
        self.prepared_rear
            .as_ref()
            .filter(|prepared| prepared.owner == owner)
    }

    /// The current frame can use a rear camera with the verified driver mask.
    pub fn applied_rear_for(&self, owner: NetId) -> bool {
        self.applied == Some(owner)
            && self
                .previous_applied
                .is_some_and(|(active, _, rear)| active == owner && rear)
    }

    /// The committed draw overrides are present in this frame.
    pub fn applied_for(&self, owner: NetId) -> bool {
        self.applied == Some(owner)
    }
}

/// Camera consumers may read the mask result after this set in PostUpdate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct FirstPersonBodyMaskStep;

pub(super) fn install(app: &mut App) {
    app.init_resource::<FirstPersonBodyView>()
        .init_resource::<MaskCache>()
        .add_systems(First, restore)
        .add_systems(
            PostUpdate,
            apply
                .in_set(FirstPersonBodyMaskStep)
                .after(super::seating::align)
                .before(AssetEventSystems)
                .before(TransformSystems::Propagate)
                .before(VisibilitySystems::CheckVisibility),
        );
}

#[derive(Default, Resource)]
struct MaskCache {
    model: Option<Entity>,
    parts: BTreeMap<Entity, PreparedPart>,
    rear_parts: BTreeMap<Entity, PreparedPart>,
    mesh_events: MessageCursor<AssetEvent<Mesh>>,
    applied: Vec<(Entity, AppliedPart)>,
}

struct PreparedPart {
    source: AssetId<Mesh>,
    joints: Vec<Entity>,
    mask: Result<DrawMask, &'static str>,
}

#[derive(Clone)]
enum DrawMask {
    Keep,
    Hide,
    Body(Handle<Mesh>),
}

enum AppliedPart {
    Hidden {
        previous: Option<RenderLayers>,
    },
    Filtered {
        source: Handle<Mesh>,
        body: AssetId<Mesh>,
    },
}

fn restore(world: &mut World) {
    world.resource_mut::<FirstPersonBodyView>().applied = None;
    world.resource_scope(|world, mut cache: Mut<MaskCache>| {
        for (part, change) in cache.applied.drain(..) {
            let Ok(mut part) = world.get_entity_mut(part) else {
                continue;
            };
            match change {
                AppliedPart::Hidden { previous } => {
                    if part.get::<RenderLayers>() == Some(&RenderLayers::none()) {
                        if let Some(previous) = previous {
                            part.insert(previous);
                        } else {
                            part.remove::<RenderLayers>();
                        }
                    }
                }
                AppliedPart::Filtered { source, body } => {
                    if let Some(mut mesh) = part.get_mut::<Mesh3d>()
                        && mesh.0.id() == body
                    {
                        mesh.0 = source;
                    }
                }
            }
        }
    });
}

fn apply(world: &mut World) {
    if !world.resource::<MaskCache>().applied.is_empty() {
        restore(world);
    }
    let view = world.resource::<FirstPersonBodyView>();
    let front_ticket = view.approved.clone();
    let rear_ticket = view.approved_rear.clone();
    let requested = view.owner;
    let desired_rear = view.rear_requested;
    let previous = view.previous_applied;
    let target = requested.and_then(|owner| {
        let visual = world
            .query::<&CharacterVisual>()
            .iter(world)
            .find(|visual| visual.id() == owner)?;
        let model = visual.active_model()?;
        let native = visual
            .visible_skin()
            .is_some_and(|id| id.get() == crate::supplied_skins::ACCDGIRL.skin_id)
            && world.get::<super::supplied::NativeModel>(model).is_some();
        Some((owner, model, desired_rear.filter(|_| native)))
    });
    let model = target.map(|(_, model, _)| model);
    let planned = world.resource_scope(|world, mut cache: Mut<MaskCache>| {
        if cache.model != model {
            cache.parts.clear();
            cache.rear_parts.clear();
            cache.model = model;
        }
        let (owner, model, desired_rear) = target?;
        if let Some(events) = world.get_resource::<Messages<AssetEvent<Mesh>>>() {
            let replaced: BTreeSet<_> = cache
                .mesh_events
                .read(events)
                .filter_map(|event| match event {
                    AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
                    _ => None,
                })
                .collect();
            cache
                .parts
                .retain(|_, part| !replaced.contains(&part.source));
            cache
                .rear_parts
                .retain(|_, part| !replaced.contains(&part.source));
        }
        let front = prepare_masks(world, model, &mut cache.parts, false).ok()?;
        let rear = if desired_rear.is_some() {
            prepare_masks(world, model, &mut cache.rear_parts, true).ok()
        } else {
            cache.rear_parts.clear();
            None
        };
        let front_token = prepared_body(owner, model, &front, false);
        let rear_token = rear
            .as_ref()
            .map(|masks| prepared_body(owner, model, masks, true));
        let front_ready = front_ticket.as_ref() == Some(&front_token);
        let rear_ready = rear_token.is_some() && rear_ticket == rear_token;
        let active = pick_mask(
            desired_rear,
            front_ready,
            rear_ready,
            previous == Some((owner, model, true)),
        );
        let masks = match active {
            Some(false) => Some(front),
            Some(true) => rear,
            None => None,
        };
        for (part, mask) in masks.into_iter().flatten() {
            let mut entity = world.entity_mut(part);
            let change = match mask {
                DrawMask::Keep => continue,
                DrawMask::Hide => {
                    let previous = entity.get::<RenderLayers>().cloned();
                    entity.insert(RenderLayers::none());
                    AppliedPart::Hidden { previous }
                }
                DrawMask::Body(body) => {
                    let id = body.id();
                    let Some(mut mesh) = entity.get_mut::<Mesh3d>() else {
                        continue;
                    };
                    let source = std::mem::replace(&mut mesh.0, body);
                    AppliedPart::Filtered { source, body: id }
                }
            };
            cache.applied.push((part, change));
        }
        Some((front_token, rear_token, active))
    });
    let mut view = world.resource_mut::<FirstPersonBodyView>();
    if let Some((front, rear, active)) = planned {
        view.applied = active.map(|_| front.owner);
        view.previous_applied = active.map(|rear| (front.owner, front.model, rear));
        view.prepared = Some(front);
        view.prepared_rear = rear;
    } else {
        view.applied = None;
        view.previous_applied = None;
        view.prepared = None;
        view.prepared_rear = None;
    }
}

fn pick_mask(
    rear_requested: Option<bool>,
    front_ready: bool,
    rear_ready: bool,
    previous_rear: bool,
) -> Option<bool> {
    if rear_ready
        && (rear_requested == Some(true)
            || (rear_requested == Some(false) && !front_ready && previous_rear))
    {
        Some(true)
    } else {
        front_ready.then_some(false)
    }
}

fn prepared_body(
    owner: NetId,
    model: Entity,
    masks: &[(Entity, DrawMask)],
    rear_cabin: bool,
) -> PreparedFirstPersonBody {
    PreparedFirstPersonBody {
        owner,
        model,
        rear_cabin,
        meshes: masks
            .iter()
            .filter_map(|(_, mask)| match mask {
                DrawMask::Body(body) => Some(body.id()),
                _ => None,
            })
            .collect(),
    }
}

fn prepare_masks(
    world: &mut World,
    model: Entity,
    cached: &mut BTreeMap<Entity, PreparedPart>,
    rear_cabin: bool,
) -> Result<Vec<(Entity, DrawMask)>, &'static str> {
    let mut parts = vec![model];
    let mut cursor = 0;
    while let Some(&part) = parts.get(cursor) {
        if parts.len() > 4096 {
            return Err("model exceeds first-person hierarchy budget");
        }
        cursor += 1;
        if let Some(children) = world.get::<Children>(part) {
            parts.extend(children.iter());
        }
    }
    cached.retain(|part, _| parts.contains(part));
    let mut heads = BTreeSet::new();
    let mut attachments = Vec::new();
    let mut masked_parts = Vec::new();
    for part in parts {
        let Some(mesh) = world.get::<Mesh3d>(part) else {
            continue;
        };
        let source = mesh.0.id();
        if world.get::<AccessoryMeshPart>(part).is_some() {
            attachments.push(part);
            continue;
        }
        let Some(skin) = world.get::<SkinnedMesh>(part) else {
            attachments.push(part);
            continue;
        };
        heads.extend(skin.joints.iter().copied().filter(|&joint| {
            matches!(
                world.get::<Name>(joint).map(Name::as_str),
                Some("Head" | "-Head")
            )
        }));
        let prepared = cached
            .get(&part)
            .filter(|entry| entry.source == source && entry.joints == skin.joints);
        let mask = if let Some(prepared) = prepared {
            prepared.mask.clone()
        } else {
            let joints = skin.joints.clone();
            let mesh = world
                .get_resource::<Assets<Mesh>>()
                .and_then(|meshes| meshes.get(source))
                .ok_or("prepared first-person source is unavailable")?;
            let indices = if rear_cabin {
                rear_cabin_indices(world, mesh, Some(skin))
            } else {
                first_person_indices(world, mesh, Some(skin))
            };
            let mask = match indices {
                Ok(FirstPersonIndices::Unchanged) => Ok(DrawMask::Keep),
                Ok(FirstPersonIndices::HeadOnly) => Ok(DrawMask::Hide),
                Ok(FirstPersonIndices::BodyOnly(indices)) => {
                    let mut body = mesh.clone();
                    body.insert_indices(indices);
                    Ok(DrawMask::Body(
                        world.resource_mut::<Assets<Mesh>>().add(body),
                    ))
                }
                Ok(FirstPersonIndices::Unskinned) => Err("expected a skinned render primitive"),
                Err(error) => Err(error),
            };
            cached.insert(
                part,
                PreparedPart {
                    source,
                    joints,
                    mask: mask.clone(),
                },
            );
            mask
        }?;
        if !matches!(mask, DrawMask::Keep) {
            masked_parts.push((part, mask));
        }
    }
    if masked_parts.is_empty() {
        return Err("no skinned head geometry is ready");
    }
    for part in attachments {
        let mut ancestor = part;
        for _ in 0..128 {
            if heads.contains(&ancestor) {
                masked_parts.push((part, DrawMask::Hide));
                break;
            }
            if ancestor == model {
                break;
            }
            let Some(parent) = world.get::<ChildOf>(ancestor) else {
                break;
            };
            ancestor = parent.parent();
        }
    }

    Ok(masked_parts)
}
