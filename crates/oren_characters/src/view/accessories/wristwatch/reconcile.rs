//! Detached watch lifecycle; intentionally unregistered until root integration.
//! Register `pub mod wristwatch` in accessories and `pub mod reconcile` in that
//! module. Initialise WristwatchReconciliation and run reconcile_wristwatches
//! after wardrobe::dress_models AND its deferred flush, before reveal_models.
//! The wardrobe bridge supplies `Dressed::matches_outfit(&[Worn]) -> bool` in
//! addition to matches_appearance. No skin GLB, shape asset or animation changes.

use super::*;
use crate::view::{
    CharacterAssets, WardrobeItem, Worn,
    models::ModelInstance,
    wardrobe::{Appearance, Dressed, Outfit, effective_outfit},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const DEFAULT_COLOR: [f32; 3] = [0.55, 0.58, 0.60];

/// Original procedural editor entry, appended alongside eyewear in F7.
/// It does not require changing the prepared skin catalogue or any GLB.
/// Selection persists even when a particular outfit's cuff covers the watch.
pub fn wristwatch_item() -> WardrobeItem {
    WardrobeItem {
        id: WRISTWATCH_ID.into(),
        slot: "watch".into(),
        hides: Vec::new(),
        neutral: 1.0,
    }
}

/// Honest result of the latest applied model/outfit/shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WristwatchStatus {
    /// Requested clothing/shape has not yet been applied to the model.
    WaitingForDress,
    /// A measured attachment belongs to this exact model's lowerarm_l.
    Ready(Entity),
    /// The selected watch is not rendered because actual visible cuff triangles cover it.
    CoveredByCuff,
    /// Geometry/assets are unavailable or the current anatomy cannot be fitted.
    Unavailable(&'static str),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FitKey {
    shape: Arc<[(String, f32)]>,
    items: Arc<[String]>,
}

impl FitKey {
    fn shape_matches(&self, appearance: Option<&Appearance>) -> bool {
        self.shape.as_ref() == appearance.map_or(&[][..], |a| a.shape.as_slice())
    }

    fn capture(
        old: Option<&Self>,
        appearance: Option<&Appearance>,
        worn: &[Worn],
    ) -> Result<Self, &'static str> {
        let shape = appearance.map_or(&[][..], |a| a.shape.as_slice());
        if shape.len() > 32
            || shape.iter().any(|(name, value)| {
                name.is_empty()
                    || name.len() > 64
                    || !value.is_finite()
                    || !(-1.0..=1.0).contains(value)
            })
            || worn.len() > 8
            || worn.iter().any(|item| item.id.len() > 128)
        {
            return Err("invalid watch appearance/outfit key");
        }
        Ok(Self {
            shape: old
                .filter(|key| key.shape.as_ref() == shape)
                .map_or_else(|| shape.to_vec().into(), |key| key.shape.clone()),
            items: old
                .filter(|key| {
                    key.items
                        .iter()
                        .map(String::as_str)
                        .eq(worn.iter().map(|w| w.id.as_str()))
                })
                .map_or_else(
                    || worn.iter().map(|w| w.id.clone()).collect::<Vec<_>>().into(),
                    |key| key.items.clone(),
                ),
        })
    }
}

struct Entry {
    owner: Entity,
    key: Option<FitKey>,
    requested: Arc<[Worn]>,
    dress_revision: Option<u32>,
    color: [f32; 3],
    handle: Option<WatchHandle>,
    error: Option<&'static str>,
    waiting: bool,
}

/// One bounded record per selected living model. Normal frames do not copy
/// shapes/outfits, scan body vertices or allocate meshes/materials.
#[derive(Resource, Default)]
pub struct WristwatchReconciliation {
    entries: BTreeMap<Entity, Entry>,
    fit_attempts: u64,
    spawned: u64,
    released: u64,
}

impl WristwatchReconciliation {
    /// Number of actual measurements, including explicit cuff/fit rejection.
    pub fn fit_attempts(&self) -> u64 {
        self.fit_attempts
    }
    /// Number of created watch roots, each owning three meshes and materials.
    pub fn spawned(&self) -> u64 {
        self.spawned
    }
    /// Number of explicitly deallocated watch handle sets.
    pub fn released(&self) -> u64 {
        self.released
    }
    /// Number of selected living models, including waiting/covered models.
    pub fn cached_models(&self) -> usize {
        self.entries.len()
    }
    /// Current model outcome; no entry means it is not selected/alive.
    pub fn status(&self, model: Entity) -> Option<WristwatchStatus> {
        let entry = self.entries.get(&model)?;
        Some(if entry.waiting {
            WristwatchStatus::WaitingForDress
        } else if let Some(handle) = &entry.handle {
            WristwatchStatus::Ready(handle.entity)
        } else if entry.error == Some(COVERED_BY_CUFF) {
            WristwatchStatus::CoveredByCuff
        } else {
            WristwatchStatus::Unavailable(entry.error.unwrap_or("watch unavailable"))
        })
    }
}

fn selected_color(worn: &[Worn]) -> Result<Option<[f32; 3]>, &'static str> {
    if worn.len() > 8 {
        return Err("watch outfit exceeds protocol bound");
    }
    let mut selected = worn.iter().filter(|w| w.id == WRISTWATCH_ID);
    let Some(item) = selected.next() else {
        return Ok(None);
    };
    if selected.next().is_some() {
        return Err("duplicate watch selection");
    }
    let color = item.color.unwrap_or(DEFAULT_COLOR);
    if color
        .iter()
        .any(|c| !c.is_finite() || !(0.0..=1.0).contains(c))
    {
        return Err("invalid watch colour");
    }
    Ok(Some(color))
}

/// Exclusive, after applied wardrobe changes. Outfit comes from CharacterLook
/// replication or F7's local preview; a cuff never silently deselects the item.
pub fn reconcile_wristwatches(world: &mut World) {
    world.init_resource::<WristwatchReconciliation>();
    let models: Vec<_> = world
        .query::<(Entity, &ModelInstance)>()
        .iter(world)
        .map(|(model, instance)| (model, instance.owner, instance.skin))
        .collect();
    world.resource_scope(|world, mut state: Mut<WristwatchReconciliation>| {
        prune(
            world,
            &mut state,
            &models.iter().map(|(model, _, _)| *model).collect(),
        );
        for (model, owner, skin) in models {
            if !belongs_to(world, model, owner) || world.get_entity(owner).is_err() {
                remove_entry(world, &mut state, model);
                continue;
            }
            if state
                .entries
                .get(&model)
                .is_some_and(|entry| entry.owner != owner)
            {
                remove_entry(world, &mut state, model);
            }
            let wardrobe = world
                .get_resource::<CharacterAssets>()
                .and_then(|assets| assets.wardrobe(skin));
            let requested = world
                .get::<Outfit>(owner)
                .map(|outfit| outfit.0.as_slice())
                .unwrap_or(&[]);
            let Ok(Some(color)) = selected_color(requested) else {
                remove_entry(world, &mut state, model);
                continue;
            };
            let appearance = world.get::<Appearance>(owner);
            let dressed = world.entity(model).get_ref::<Dressed>();
            let revision = dressed.as_ref().map(|d| d.last_changed().get());
            if !dressed
                .as_ref()
                .is_some_and(|d| d.matches_appearance(appearance))
                || wardrobe.is_none()
            {
                wait_for_dress(world, &mut state, model, owner);
                continue;
            }
            // Equality uses actual request values as well as Bevy's dress
            // revision: two edits within one change tick cannot conceal a key
            // change. No Vec/String clone occurs on the normal frame path.
            if let Some(entry) = state.entries.get(&model)
                && !entry.waiting
                && entry.dress_revision == revision
                && entry.requested.as_ref() == requested
                && entry
                    .key
                    .as_ref()
                    .is_some_and(|key| key.shape_matches(appearance))
                && entry
                    .handle
                    .as_ref()
                    .is_none_or(|h| valid_attachment(world, owner, model, h))
            {
                continue;
            }
            let Some(wardrobe) = wardrobe else {
                continue;
            };
            let worn = effective_outfit(wardrobe, world.get::<Outfit>(owner));
            if !dressed.as_ref().is_some_and(|d| d.matches_outfit(&worn)) {
                wait_for_dress(world, &mut state, model, owner);
                continue;
            }
            // Procedural watch/eyewear IDs are deliberately absent from the
            // GLB wardrobe. `worn` proves the clothing/cuff state actually
            // applied by dress_models; the explicit Outfit selects the watch.
            let old = state.entries.get(&model);
            let Ok(key) = FitKey::capture(old.and_then(|e| e.key.as_ref()), appearance, &worn)
            else {
                remove_entry(world, &mut state, model);
                continue;
            };
            let requested = old
                .filter(|e| e.requested.as_ref() == requested)
                .map_or_else(|| Arc::from(requested.to_vec()), |e| e.requested.clone());
            apply_ready(
                world,
                &mut state,
                ReadyModel {
                    model,
                    owner,
                    key,
                    requested,
                    revision,
                    color,
                },
            );
        }
    });
}

struct ReadyModel {
    model: Entity,
    owner: Entity,
    key: FitKey,
    requested: Arc<[Worn]>,
    revision: Option<u32>,
    color: [f32; 3],
}

fn apply_ready(world: &mut World, state: &mut WristwatchReconciliation, ready: ReadyModel) {
    if state
        .entries
        .get(&ready.model)
        .is_some_and(|entry| entry.owner != ready.owner)
    {
        remove_entry(world, state, ready.model);
    }
    if let Some(entry) = state.entries.get_mut(&ready.model)
        && entry.key.as_ref() == Some(&ready.key)
    {
        if let Some(handle) = &entry.handle {
            if valid_attachment(world, ready.owner, ready.model, handle) {
                if entry.color != ready.color
                    && let Some(mut materials) =
                        world.get_resource_mut::<Assets<StandardMaterial>>()
                    && let Some(mut material) = materials.get_mut(&handle.materials[0])
                {
                    material.base_color =
                        Color::srgb(ready.color[0], ready.color[1], ready.color[2]);
                }
                if let Some(mut visibility) = world.get_mut::<Visibility>(handle.entity) {
                    *visibility = Visibility::Inherited;
                }
                entry.color = ready.color;
                entry.requested = ready.requested;
                entry.dress_revision = ready.revision;
                entry.waiting = false;
                return;
            }
        } else if entry.dress_revision == ready.revision {
            // An unchanged rejected cuff/anatomy is not scanned every frame.
            entry.requested = ready.requested;
            entry.color = ready.color;
            entry.waiting = false;
            return;
        }
    }
    state.fit_attempts = state.fit_attempts.saturating_add(1);
    let result = measure_wristwatch(world, ready.model)
        .and_then(|fit| spawn_wristwatch(world, ready.owner, ready.model, &fit, ready.color));
    remove_entry(world, state, ready.model);
    let (handle, error) = match result {
        Ok(handle) => {
            state.spawned = state.spawned.saturating_add(1);
            (Some(handle), None)
        }
        Err(reason) => {
            if reason != COVERED_BY_CUFF {
                warn!("Wristwatch model {}: {reason}", ready.model);
            }
            (None, Some(reason))
        }
    };
    state.entries.insert(
        ready.model,
        Entry {
            owner: ready.owner,
            key: Some(ready.key),
            requested: ready.requested,
            dress_revision: ready.revision,
            color: ready.color,
            handle,
            error,
            waiting: false,
        },
    );
}

fn valid_attachment(world: &World, owner: Entity, model: Entity, handle: &WatchHandle) -> bool {
    if !world
        .get::<AccessoryInstance>(handle.entity)
        .is_some_and(|a| a.owner == owner && a.model == model)
        || !belongs_to(world, handle.entity, model)
        || !world
            .get::<ChildOf>(handle.entity)
            .is_some_and(|p| world.get::<Name>(p.parent()).map(Name::as_str) == Some("lowerarm_l"))
    {
        return false;
    }
    let Some(children) = world.get::<Children>(handle.entity) else {
        return false;
    };
    children.len() == 3
        && (0..3).all(|i| {
            world
                .get_resource::<Assets<Mesh>>()
                .is_some_and(|m| m.get(&handle.meshes[i]).is_some())
                && world
                    .get_resource::<Assets<StandardMaterial>>()
                    .is_some_and(|m| m.get(&handle.materials[i]).is_some())
                && children.iter().any(|child| {
                    world
                        .get::<Mesh3d>(child)
                        .is_some_and(|m| m.0 == handle.meshes[i])
                        && world
                            .get::<MeshMaterial3d<StandardMaterial>>(child)
                            .is_some_and(|m| m.0 == handle.materials[i])
                        && world.get::<AccessoryMeshPart>(child).is_some()
                })
        })
}

fn wait_for_dress(
    world: &mut World,
    state: &mut WristwatchReconciliation,
    model: Entity,
    owner: Entity,
) {
    let entry = state.entries.entry(model).or_insert_with(|| Entry {
        owner,
        key: None,
        requested: Arc::from([]),
        dress_revision: None,
        color: DEFAULT_COLOR,
        handle: None,
        error: None,
        waiting: true,
    });
    entry.waiting = true;
    if let Some(handle) = &entry.handle
        && let Some(mut visibility) = world.get_mut::<Visibility>(handle.entity)
    {
        *visibility = Visibility::Hidden;
    }
}

fn prune(world: &mut World, state: &mut WristwatchReconciliation, live: &BTreeSet<Entity>) {
    let removed: Vec<_> = state
        .entries
        .keys()
        .copied()
        .filter(|model| !live.contains(model))
        .collect();
    for model in removed {
        remove_entry(world, state, model);
    }
}

fn remove_entry(world: &mut World, state: &mut WristwatchReconciliation, model: Entity) {
    if let Some(entry) = state.entries.remove(&model)
        && let Some(handle) = entry.handle
    {
        remove_wristwatch(world, handle);
        state.released = state.released.saturating_add(1);
    }
}
