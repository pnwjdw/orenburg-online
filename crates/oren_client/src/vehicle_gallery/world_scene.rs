//! Render the verified stock GLB at the server's presented physical pose.

use super::{
    Gallery, Result, manifest,
    scene::paint::{Paint, Selection},
};
use crate::replication::VehicleFrame;
use bevy::{
    asset::LoadState,
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    world_serialization::WorldInstanceReady,
};
use oren_shared::{NetId, VehicleSnapshot};
use oren_vehicles::VehicleId;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
/// Presentation added on top of a car's own meshes (lamp lenses, plates,
/// dirt shells): body measurement, dents and glass detection skip it.
#[derive(Component)]
pub(crate) struct Overlay;

mod cabin_view;
mod carpet;
mod damage;
mod exhaust;
mod grime;
mod lamps;
mod panel_pose;
mod plates;
mod tuning;
mod wheel_pose;
mod winter;

/// Limit asset verification on the IO pool when a snapshot introduces many cars at once.
const MAX_VERIFYING: usize = 2;
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default, Resource)]
pub(crate) struct WorldCars(BTreeMap<NetId, VehicleView>);

impl WorldCars {
    pub(crate) fn stock_cabin_root(&self, vehicle: NetId) -> Option<Entity> {
        match self.0.get(&vehicle)? {
            VehicleView::Ready { root, tuning, .. } if tuning.shows(&[]) => Some(*root),
            _ => None,
        }
    }
}

enum VehicleView {
    Verifying(Task<Result<manifest::VerifiedModel>>),
    Loading {
        root: Entity,
        handle: Handle<WorldAsset>,
        since: Instant,
        stock: Box<manifest::VerifiedModel>,
    },
    Ready {
        root: Entity,
        paint: Paint,
        current_paint: Option<[u8; 3]>,
        wheels: Box<wheel_pose::WheelBindings>,
        panels: Box<panel_pose::PanelBindings>,
        tuning: Box<tuning::Tuning>,
    },
    Failed,
}

#[derive(Component)]
struct WorldCarRoot;

#[derive(Component)]
struct WorldCarReady;

pub(super) fn install(app: &mut App) {
    damage::install(app);
    exhaust::install(app);
    lamps::install(app);
    cabin_view::install(app);
    plates::install(app);
    grime::install(app);
    winter::install(app);
    app.init_resource::<WorldCars>()
        .init_resource::<carpet::Variants>()
        .add_observer(scene_ready)
        .add_systems(Update, sync_world_cars.after(crate::update_bridge));
}

fn scene_ready(
    event: On<WorldInstanceReady>,
    roots: Query<(), With<WorldCarRoot>>,
    mut commands: Commands,
) {
    if roots.contains(event.entity) {
        commands.entity(event.entity).insert(WorldCarReady);
    }
}

fn sync_world_cars(world: &mut World) {
    if world.resource::<VehicleFrame>().0.is_empty() && world.resource::<WorldCars>().0.is_empty() {
        return;
    }
    world.resource_scope(|world, frame: Mut<VehicleFrame>| {
        world.resource_scope(|world, mut cars: Mut<WorldCars>| {
            cars.0.retain(|id, view| {
                if frame
                    .0
                    .binary_search_by_key(id, |vehicle| vehicle.id)
                    .is_ok()
                {
                    return true;
                }
                view.remove(world);
                false
            });
            let mut verifying = cars
                .0
                .values()
                .filter(|view| matches!(view, VehicleView::Verifying(_)))
                .count();
            for car in &frame.0 {
                if let Some(view) = cars.0.get_mut(&car.id) {
                    view.update(world, car);
                } else if verifying < MAX_VERIFYING {
                    let view = match begin_verification(world, car) {
                        Ok(task) => {
                            verifying += 1;
                            VehicleView::Verifying(task)
                        }
                        Err(message) => {
                            warn!("Машина № {}: {message}", car.id.get());
                            VehicleView::Failed
                        }
                    };
                    cars.0.insert(car.id, view);
                }
            }
        });
    });
}

fn begin_verification(
    world: &World,
    car: &VehicleSnapshot,
) -> Result<Task<Result<manifest::VerifiedModel>>> {
    let id = VehicleId::new(&car.model).map_err(|error| error.to_string())?;
    let gallery = world.resource::<Gallery>();
    let (root, model) = gallery.catalog.world_model(&id)?;
    if model.sha256 != car.model_sha256 {
        return Err("SHA штатного кузова отличается от серверного".into());
    }
    Ok(IoTaskPool::get().spawn(async move { manifest::verify_world_model(&root, &model, &id) }))
}

impl VehicleView {
    fn update(&mut self, world: &mut World, car: &VehicleSnapshot) {
        let transform = Transform::from_translation(Vec3::from_array(car.pose.position))
            .with_rotation(Quat::from_array(car.pose.rotation));
        match self {
            Self::Verifying(task) => {
                let Some(verified) = check_ready(task) else {
                    return;
                };
                match verified {
                    Ok(stock) => {
                        let handle = world
                            .resource::<AssetServer>()
                            .load(format!("{}#Scene0", stock.metadata.path));
                        let root = world
                            .spawn((
                                WorldAssetRoot(handle.clone()),
                                WorldCarRoot,
                                Visibility::Hidden,
                                transform,
                            ))
                            .id();
                        *self = Self::Loading {
                            root,
                            handle,
                            since: Instant::now(),
                            stock: Box::new(stock),
                        };
                    }
                    Err(message) => {
                        warn!("Машина № {}: {message}", car.id.get());
                        *self = Self::Failed;
                    }
                }
            }
            Self::Loading {
                root,
                handle,
                since,
                stock,
            } => {
                if world.get::<WorldCarReady>(*root).is_some() {
                    let verified = tuning::Tuning::new(world, *root, stock);
                    let tuning = match verified {
                        Ok(tuning) => Box::new(tuning),
                        Err(message) => {
                            warn!("Машина № {}: {message}", car.id.get());
                            world.despawn(*root);
                            *self = Self::Failed;
                            return;
                        }
                    };
                    if let Err(message) = carpet::bind(world, *root, &stock.metadata) {
                        warn!("Ковролин машины № {}: {message}", car.id.get());
                    }
                    if let Some(pipe) = exhaust::bind(&car.model, &stock.metadata) {
                        world.entity_mut(*root).insert(pipe);
                    }
                    world.entity_mut(*root).insert(winter::BodyBounds(
                        stock.metadata.bounds.map(Vec3::from_array),
                    ));
                    let mut paint = Paint::default();
                    apply_colour(world, &mut paint, *root, car);
                    let wheels = wheel_pose::WheelBindings::read(world, *root);
                    let mut panels = panel_pose::PanelBindings::read(
                        world,
                        *root,
                        &car.model,
                        &car.model_sha256,
                    );
                    panels.apply(world, car.panels);
                    wheels.apply(
                        world,
                        car.wheels,
                        car.middle_wheels,
                        car.front_middle_wheels,
                    );
                    world
                        .entity_mut(*root)
                        .insert((transform, Visibility::Inherited));
                    *self = Self::Ready {
                        root: *root,
                        paint,
                        current_paint: car.paint,
                        wheels: Box::new(wheels),
                        panels: Box::new(panels),
                        tuning,
                    };
                } else {
                    let failure = match world.resource::<AssetServer>().load_state(handle.id()) {
                        LoadState::Failed(error) => Some(error.to_string()),
                        _ if since.elapsed() >= LOAD_TIMEOUT => {
                            Some("Превышено время загрузки кузова".into())
                        }
                        _ => None,
                    };
                    if let Some(message) = failure {
                        warn!("Машина № {}: {message}", car.id.get());
                        world.despawn(*root);
                        *self = Self::Failed;
                    }
                }
            }
            Self::Ready {
                root,
                paint,
                current_paint,
                wheels,
                panels,
                tuning,
            } => {
                if *current_paint != car.paint {
                    apply_colour(world, paint, *root, car);
                    *current_paint = car.paint;
                }
                wheels.apply(
                    world,
                    car.wheels,
                    car.middle_wheels,
                    car.front_middle_wheels,
                );
                if let Err(message) = tuning.update(world, car) {
                    warn!("Тюнинг машины № {}: {message}", car.id.get());
                }
                panels.apply(world, car.panels);
                tuning.apply_wheels(world, car);
                world.entity_mut(*root).insert(transform);
            }
            Self::Failed => {}
        }
    }

    fn remove(&mut self, world: &mut World) {
        match self {
            Self::Loading { root, .. } => {
                world.despawn(*root);
            }
            Self::Ready { root, paint, .. } => {
                paint.restore(world);
                world.despawn(*root);
            }
            Self::Verifying(_) | Self::Failed => {}
        }
    }
}

fn apply_colour(world: &mut World, paint: &mut Paint, root: Entity, car: &VehicleSnapshot) {
    let selection = car.paint.map(|rgb| {
        Selection::new(
            root,
            rgb.map(|value| f32::from(value) / 255.0),
            &car.model_sha256,
        )
    });
    if let Err(message) = paint.apply(world, selection) {
        warn!("Окраска машины № {}: {message}", car.id.get());
    }
}
