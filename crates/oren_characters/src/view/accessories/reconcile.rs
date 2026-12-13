//! Exclusive post-dressing reconciliation. Register after `dress_models` with
//! its deferred commands applied, and before `reveal_models`. This file is not
//! registered by itself. The wardrobe bridge must provide the read-only
//! `Dressed::matches_appearance(Option<&Appearance>)` accessor.

use super::*;
use crate::view::{
    models::ModelInstance,
    supplied::NativeModel,
    wardrobe::{Appearance, Dressed, Outfit},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const DEFAULT_COLOR: [f32; 3] = [0.075, 0.085, 0.105];

#[derive(Clone, Debug, Default, PartialEq)]
struct ShapeKey(Arc<[(String, f32)]>);

impl ShapeKey {
    fn matches(&self, appearance: Option<&Appearance>) -> bool {
        let shape = appearance.map_or(&[][..], |a| a.shape.as_slice());
        self.0.as_ref() == shape
    }

    fn capture(appearance: Option<&Appearance>) -> Result<Self, &'static str> {
        let shape = appearance.map_or(&[][..], |a| a.shape.as_slice());
        if shape.len() > 32
            || shape.iter().any(|(name, weight)| {
                name.is_empty()
                    || name.len() > 64
                    || !weight.is_finite()
                    || !(-1.0..=1.0).contains(weight)
            })
        {
            return Err("invalid accessory appearance request");
        }
        Ok(Self(shape.to_vec().into()))
    }
}

struct Entry {
    owner: Entity,
    shape: ShapeKey,
    style: EyewearStyle,
    color: [f32; 3],
    attachment: Option<AccessoryHandle>,
    /// Only a failed fit needs the dressing revision as an explicit retry event.
    failure_revision: Option<u32>,
    error: Option<&'static str>,
    waiting_for_dress: bool,
}

/// Read-only outcome for one selected model; cached failures are not called a fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EyewearStatus {
    /// The owner's requested shape has not yet been applied to this model.
    WaitingForDress,
    /// A fitted, independently owned attachment is present.
    Ready(Entity),
    /// Geometry was not usable; retry follows a new dress/shape/selection/model.
    Unavailable(&'static str),
}

/// One bounded entry per selected, living ModelInstance. No mesh vertices or
/// historical outfits are retained here. Shape strings are copied only when
/// the shape changes, never during ordinary animation or colour-only changes.
#[derive(Resource, Default)]
pub struct EyewearReconciliation {
    entries: BTreeMap<Entity, Entry>,
    fit_attempts: u64,
    spawned: u64,
    released: u64,
}

impl EyewearReconciliation {
    /// Number of actual model measurements, including cached unsuccessful ones.
    pub fn fit_attempts(&self) -> u64 {
        self.fit_attempts
    }

    /// Number of successfully spawned attachments.
    pub fn spawned(&self) -> u64 {
        self.spawned
    }

    /// Number of owned attachment handle sets explicitly released.
    pub fn released(&self) -> u64 {
        self.released
    }

    /// Number of living selected models for which a fit was attempted.
    pub fn cached_models(&self) -> usize {
        self.entries.len()
    }

    /// Current result for this model; `None` means unselected or not dressed yet.
    pub fn status(&self, model: Entity) -> Option<EyewearStatus> {
        let entry = self.entries.get(&model)?;
        Some(if entry.waiting_for_dress {
            EyewearStatus::WaitingForDress
        } else if let Some(attachment) = &entry.attachment {
            EyewearStatus::Ready(attachment.entity)
        } else {
            EyewearStatus::Unavailable(entry.error.unwrap_or("accessory unavailable"))
        })
    }
}

#[derive(Clone, Copy)]
struct ModelInput {
    model: Entity,
    owner: Entity,
    dressed_revision: Option<u32>,
    shape_applied: bool,
}

/// Reconcile the original eyewear with the owner's server-backed `Outfit` and
/// local F7 preview. This exclusive system sees completed wardrobe mutations.
/// Success is cached across animation; colour edits mutate only the owned
/// material. Failed fits are memoized until explicit new dressing evidence.
pub fn reconcile_eyewear(world: &mut World) {
    world.init_resource::<EyewearReconciliation>();
    let models: Vec<_> = world
        .query::<(Entity, &ModelInstance)>()
        .iter(world)
        .map(|(model, instance)| (model, instance.owner))
        .collect();
    let models: Vec<_> = models
        .into_iter()
        .map(|(model, owner)| {
            if world.get::<NativeModel>(model).is_some() {
                let revision = world
                    .entity(model)
                    .get_ref::<ModelInstance>()
                    .filter(|instance| instance.bound)
                    .map(|instance| instance.last_changed().get());
                return ModelInput {
                    model,
                    owner,
                    dressed_revision: revision,
                    shape_applied: revision.is_some(),
                };
            }
            let appearance = world.get::<Appearance>(owner);
            let dressed = world.entity(model).get_ref::<Dressed>();
            ModelInput {
                model,
                owner,
                dressed_revision: dressed.as_ref().map(|d| d.last_changed().get()),
                shape_applied: dressed
                    .as_ref()
                    .is_some_and(|d| d.matches_appearance(appearance)),
            }
        })
        .collect();
    world.resource_scope(|world, mut state: Mut<EyewearReconciliation>| {
        synchronize(world, &mut state, &models);
    });
}

fn synchronize(world: &mut World, state: &mut EyewearReconciliation, models: &[ModelInput]) {
    let live: BTreeSet<_> = models.iter().map(|m| m.model).collect();
    let removed: Vec<_> = state
        .entries
        .keys()
        .copied()
        .filter(|model| !live.contains(model))
        .collect();
    for model in removed {
        remove_entry(world, state, model);
    }
    for input in models {
        reconcile_one(world, state, *input);
    }
}

fn requested_frame(
    world: &World,
    owner: Entity,
) -> Result<Option<(EyewearStyle, [f32; 3])>, &'static str> {
    let Some(outfit) = world.get::<Outfit>(owner) else {
        return Ok(None);
    };
    if outfit.0.len() > 8 {
        return Err("accessory outfit exceeds protocol bound");
    }
    let Some((item, style, default_color)) =
        outfit.0.iter().find_map(|worn| match worn.id.as_str() {
            EYEWEAR_ID => Some((worn, EyewearStyle::Round, DEFAULT_COLOR)),
            SHUTTER_FRAME_ID => Some((worn, EyewearStyle::Shutter, [1.0; 3])),
            _ => None,
        })
    else {
        return Ok(None);
    };
    let color = item.color.unwrap_or(default_color);
    if color
        .into_iter()
        .any(|c| !c.is_finite() || !(0.0..=1.0).contains(&c))
    {
        return Err("invalid accessory colour request");
    }
    Ok(Some((style, color)))
}

fn reconcile_one(world: &mut World, state: &mut EyewearReconciliation, input: ModelInput) {
    let Ok(Some((style, color))) = requested_frame(world, input.owner) else {
        remove_entry(world, state, input.model);
        return;
    };
    if world.get_entity(input.owner).is_err() || !belongs_to(world, input.model, input.owner) {
        remove_entry(world, state, input.model);
        return;
    }
    if state
        .entries
        .get(&input.model)
        .is_some_and(|entry| entry.owner != input.owner || entry.style != style)
    {
        remove_entry(world, state, input.model);
    }
    if style == EyewearStyle::Shutter
        && !world
            .get_resource::<ShutterFrameSource>()
            .zip(world.get_resource::<AssetServer>())
            .is_some_and(|(source, server)| source.ready(server))
    {
        return;
    }
    if !input.shape_applied || input.dressed_revision.is_none() {
        if let Some(entry) = state.entries.get_mut(&input.model) {
            entry.waiting_for_dress = true;
            if let Some(handle) = &entry.attachment
                && let Some(mut visibility) = world.get_mut::<Visibility>(handle.entity)
            {
                *visibility = Visibility::Hidden;
            }
        }
        return;
    }

    let appearance = if world.get::<NativeModel>(input.model).is_some() {
        None
    } else {
        world.get::<Appearance>(input.owner)
    };
    let shape_matches = state
        .entries
        .get(&input.model)
        .is_some_and(|entry| entry.shape.matches(appearance));
    if shape_matches && let Some(entry) = state.entries.get_mut(&input.model) {
        entry.waiting_for_dress = false;
        if let Some(handle) = &entry.attachment {
            let valid_child = world
                .get::<AccessoryInstance>(handle.entity)
                .is_some_and(|a| a.owner == input.owner && a.model == input.model)
                && belongs_to(world, handle.entity, input.model);
            let resources_exist = world
                .get_resource::<Assets<Mesh>>()
                .is_some_and(|meshes| meshes.get(&handle.mesh).is_some())
                && world
                    .get_resource::<Assets<StandardMaterial>>()
                    .is_some_and(|materials| materials.get(&handle.material).is_some());
            if valid_child && resources_exist {
                if entry.color != color
                    && let Some(mut materials) =
                        world.get_resource_mut::<Assets<StandardMaterial>>()
                    && let Some(mut material) = materials.get_mut(&handle.material)
                {
                    style.apply_color(&mut material, color);
                    entry.color = color;
                }
                if let Some(mut visibility) = world.get_mut::<Visibility>(handle.entity)
                    && *visibility != Visibility::Inherited
                {
                    *visibility = Visibility::Inherited;
                }
                return;
            }
        } else if entry.failure_revision == input.dressed_revision {
            // A bad face must not scan 200k vertices on every animation frame.
            return;
        }
    }

    let prior_shape = state
        .entries
        .get(&input.model)
        .filter(|_| shape_matches)
        .map(|entry| entry.shape.clone());
    let shape = match prior_shape.map_or_else(|| ShapeKey::capture(appearance), Ok) {
        Ok(shape) => shape,
        Err(_) => {
            remove_entry(world, state, input.model);
            return;
        }
    };
    state.fit_attempts = state.fit_attempts.saturating_add(1);
    let result = measure_eyewear(world, input.model)
        .and_then(|fit| spawn_frame(world, input.owner, input.model, &fit, style, color));
    // Build before removing the old attachment, but never retain stale fitted
    // geometry after a requested shape failed. All old CPU/GPU asset handles
    // are explicitly removed, including when the model was already despawned.
    remove_entry(world, state, input.model);
    let (attachment, error) = match result {
        Ok(handle) => {
            state.spawned = state.spawned.saturating_add(1);
            (Some(handle), None)
        }
        Err(reason) => {
            warn!("Eyewear model {0}: {reason}", input.model);
            (None, Some(reason))
        }
    };
    state.entries.insert(
        input.model,
        Entry {
            owner: input.owner,
            shape,
            style,
            color,
            attachment,
            failure_revision: if error.is_some() {
                input.dressed_revision
            } else {
                None
            },
            error,
            waiting_for_dress: false,
        },
    );
}

fn remove_entry(world: &mut World, state: &mut EyewearReconciliation, model: Entity) {
    if let Some(entry) = state.entries.remove(&model)
        && let Some(handle) = entry.attachment
    {
        if world.get_entity(handle.entity).is_ok() {
            world.despawn(handle.entity);
        }
        if let Some(mut meshes) = world.get_resource_mut::<Assets<Mesh>>() {
            meshes.remove(handle.mesh.id());
        }
        if let Some(mut materials) = world.get_resource_mut::<Assets<StandardMaterial>>() {
            materials.remove(handle.material.id());
        }
        state.released = state.released.saturating_add(1);
    }
}
