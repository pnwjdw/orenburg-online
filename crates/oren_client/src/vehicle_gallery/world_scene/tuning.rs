//! Display a complete authoritative selection only after every GLB is ready.

use super::{Gallery, LOAD_TIMEOUT, Result, WorldCarReady, WorldCarRoot, manifest};
use crate::vehicle_gallery::scene;
use bevy::{
    asset::LoadState,
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};
use oren_shared::VehicleSnapshot;
use oren_vehicles::{TuningSlot, VehicleId};
use std::{collections::BTreeMap, sync::Arc, time::Instant};

pub(super) struct Tuning {
    stock: Arc<manifest::VerifiedModel>,
    nodes: BTreeMap<String, Entity>,
    requested: Vec<String>,
    pending: Option<Pending>,
    installed: Installed,
}

type VerifiedParts = Vec<(manifest::Part, manifest::VerifiedModel)>;

enum Pending {
    Verifying(Task<Result<VerifiedParts>>),
    Loading {
        parts: Vec<LoadingPart>,
        started: Instant,
    },
}

struct LoadingPart {
    root: Entity,
    handle: Handle<WorldAsset>,
    source: manifest::Part,
    model: manifest::VerifiedModel,
}

#[derive(Default)]
struct Installed {
    names: Vec<String>,
    roots: Vec<Entity>,
    hidden: Vec<(Entity, Visibility)>,
    wheels: Option<super::wheel_pose::WheelBindings>,
}

impl Tuning {
    pub(super) fn new(
        world: &World,
        root: Entity,
        stock: &manifest::VerifiedModel,
    ) -> Result<Self> {
        let nodes = scene::verified_nodes(world, root, stock, &scene::descendants(world, root)?)?;
        Ok(Self {
            stock: Arc::new(stock.clone()),
            nodes,
            requested: Vec::new(),
            pending: None,
            installed: Installed::default(),
        })
    }

    pub(super) fn update(&mut self, world: &mut World, car: &VehicleSnapshot) -> Result {
        if self.requested != car.parts {
            if let Some(Pending::Loading { parts, .. }) = self.pending.take() {
                discard(world, parts);
            }
            self.requested.clone_from(&car.parts);
            if self.requested.is_empty() {
                self.installed.remove(world);
                return Ok(());
            }
            let id = VehicleId::new(&car.model).map_err(|error| error.to_string())?;
            let (root, requested, allow_images) = world
                .resource::<Gallery>()
                .catalog
                .world_parts(&id, &self.requested)?;
            let stock = Arc::clone(&self.stock);
            self.pending = Some(Pending::Verifying(IoTaskPool::get().spawn(async move {
                requested
                    .into_iter()
                    .map(|part| {
                        let verified =
                            manifest::verify_fitted_part(&root, &stock, &part, allow_images)?;
                        Ok((part, verified))
                    })
                    .collect()
            })));
        }
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        self.pending = match pending {
            Pending::Verifying(mut task) => match check_ready(&mut task) {
                Some(result) => Some(Pending::Loading {
                    parts: self.spawn(world, result?)?,
                    started: Instant::now(),
                }),
                None => Some(Pending::Verifying(task)),
            },
            Pending::Loading { parts, started } => {
                if parts
                    .iter()
                    .all(|part| world.get::<WorldCarReady>(part.root).is_some())
                {
                    if let Err(error) = self.commit(world, &parts) {
                        discard(world, parts);
                        return Err(error);
                    }
                    None
                } else if started.elapsed() >= LOAD_TIMEOUT
                    || parts.iter().any(|part| {
                        matches!(
                            world.resource::<AssetServer>().load_state(part.handle.id()),
                            LoadState::Failed(_)
                        )
                    })
                {
                    discard(world, parts);
                    return Err("Не удалось загрузить все детали комплектации".into());
                } else {
                    Some(Pending::Loading { parts, started })
                }
            }
        };
        Ok(())
    }

    fn spawn(&self, world: &mut World, verified: VerifiedParts) -> Result<Vec<LoadingPart>> {
        let mounts = verified
            .iter()
            .map(|(part, _)| {
                self.nodes
                    .get(&part.mount)
                    .copied()
                    .filter(|entity| world.get_entity(*entity).is_ok())
                    .ok_or_else(|| format!("Нет загруженного крепления {}", part.mount))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(verified
            .into_iter()
            .zip(mounts)
            .map(|((source, model), mount)| {
                let handle: Handle<WorldAsset> = world
                    .resource::<AssetServer>()
                    .load(format!("{}#Scene0", model.metadata.path));
                let root = world
                    .spawn((
                        WorldAssetRoot(handle.clone()),
                        WorldCarRoot,
                        Transform::default(),
                        Visibility::Hidden,
                        ChildOf(mount),
                    ))
                    .id();
                LoadingPart {
                    root,
                    handle,
                    source,
                    model,
                }
            })
            .collect())
    }

    fn commit(&mut self, world: &mut World, parts: &[LoadingPart]) -> Result {
        let mut replacements = Vec::new();
        let mut wheels = None;
        for part in parts {
            let entities = scene::descendants(world, part.root)?;
            scene::verified_nodes(world, part.root, &part.model, &entities)?;
            for name in &part.source.replace_nodes {
                replacements.push(*self.nodes.get(name).ok_or("Нет заменяемого узла кузова")?);
            }
            if part.source.slot == TuningSlot::Wheels.asset_key() {
                let bindings = super::wheel_pose::WheelBindings::read(world, part.root);
                if !bindings.replaces(&self.nodes, &part.source.replace_nodes) {
                    return Err("Комплект не заменяет все штатные колёса".into());
                }
                wheels = Some(bindings);
            }
        }
        let targets = scene::replacement_targets(world, &replacements)?;
        if parts.iter().any(|part| targets.contains(&part.root)) {
            return Err("Крепление попало в заменяемую геометрию".into());
        }
        self.installed.remove(world);
        let hidden = scene::hide(world, targets);
        let roots = parts
            .iter()
            .map(|part| {
                world.entity_mut(part.root).insert(Visibility::Inherited);
                part.root
            })
            .collect();
        self.installed = Installed {
            names: self.requested.clone(),
            roots,
            hidden,
            wheels,
        };
        Ok(())
    }

    pub(super) fn apply_wheels(&self, world: &mut World, car: &VehicleSnapshot) {
        if let Some(bindings) = &self.installed.wheels {
            bindings.apply(
                world,
                car.wheels,
                car.middle_wheels,
                car.front_middle_wheels,
            );
        }
    }

    pub(super) fn shows(&self, parts: &[String]) -> bool {
        self.installed.names == parts && self.pending.is_none()
    }
}

impl Installed {
    fn remove(&mut self, world: &mut World) {
        scene::restore(world, std::mem::take(&mut self.hidden));
        for root in self.roots.drain(..) {
            world.despawn(root);
        }
        self.names.clear();
        self.wheels = None;
    }
}

fn discard(world: &mut World, parts: Vec<LoadingPart>) {
    for part in parts {
        world.despawn(part.root);
    }
}
