use super::{
    Gallery, GalleryCamera, Result,
    manifest::{self, VerifiedModel},
    stock_loadout,
};
use bevy::{
    asset::LoadState,
    camera::{Exposure, visibility::RenderLayers},
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    light::{EnvironmentMapLight, ShadowFilteringMethod},
    prelude::*,
    world_serialization::WorldInstanceReady,
};
use oren_vehicles::{PartId, TuningSlot, VehicleId};
pub(super) mod paint;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const LAYER: usize = 31;
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Component)]
struct Loading;
#[derive(Component)]
struct Ready;

pub(super) struct Preview {
    pub(super) container: Entity,
    pub(super) camera: Entity,
    pub stock: Option<Stock>,
    pub pending: Option<Pending>,
    installed: BTreeMap<TuningSlot, Installed>,
}

pub(super) struct Stock {
    root: Entity,
    nodes: BTreeMap<String, Entity>,
}

pub(super) struct Pending {
    root: Entity,
    handle: Handle<WorldAsset>,
    started: Instant,
    kind: Kind,
}

#[derive(Clone)]
enum Kind {
    Stock,
    Vehicle { id: VehicleId },
    Part { slot: TuningSlot, id: PartId },
}

struct Installed {
    root: Entity,
    hidden: Vec<(Entity, Visibility)>,
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<paint::Paint>()
        .add_observer(ready)
        .add_systems(Update, tick);
}

fn ready(event: On<WorldInstanceReady>, roots: Query<(), With<Loading>>, mut commands: Commands) {
    if roots.contains(event.entity) {
        commands.entity(event.entity).insert(Ready);
    }
}

fn tick(world: &mut World) {
    world.resource_scope(|world, mut gallery: Mut<Gallery>| {
        if !gallery.open {
            let _ = paint::sync(world, None);
            if let Some(preview) = gallery.scene.take() {
                world.despawn(preview.container);
            }
            return;
        }
        if let Err(error) = advance(world, &mut gallery) {
            gallery.error = Some(error);
            gallery.request = None;
            gallery.vehicle_request = None;
            if let Some(preview) = &mut gallery.scene
                && let Some(pending) = preview.pending.take()
            {
                world.despawn(pending.root);
            }
        }
        let selection = gallery.paint_rgb.and_then(|rgb| {
            let root = gallery.scene.as_ref()?.stock.as_ref()?.root;
            gallery
                .catalog
                .user_supplied()
                .then(|| paint::Selection::new(root, rgb, &gallery.catalog.stock.metadata.sha256))
        });
        if let Err(error) = paint::sync(world, selection) {
            gallery.error = Some(error);
            gallery.paint_rgb = None;
        }
    });
}

fn advance(world: &mut World, gallery: &mut Gallery) -> Result {
    if gallery.scene.is_none() && gallery.error.is_some() {
        return Ok(());
    }
    if gallery.scene.is_none() {
        gallery.loadout = stock_loadout(&gallery.catalog)?;
        gallery.error = None;
        gallery.catalog.recheck(&gallery.catalog.stock)?;
        let preview = spawn(world, &gallery.catalog.stock)?;
        gallery.scene = Some(preview);
    }
    let preview = gallery.scene.as_mut().ok_or("Нет состояния витрины")?;
    // Camera belongs exclusively to this gallery. No FollowCamera or game
    // camera/projection/visibility settings are changed or need restoration.
    let azimuth = gallery.azimuth.to_radians();
    let elevation = gallery.elevation.to_radians();
    let (target, default_distance) = super::stock_framing(gallery.catalog.stock.metadata.bounds);
    let offset = Vec3::new(
        azimuth.sin() * elevation.cos(),
        elevation.sin(),
        azimuth.cos() * elevation.cos(),
    ) * gallery.distance;
    let mut pose = Transform::from_translation(target + offset).looking_at(target, Vec3::Y);
    // Leave the front quarter clear of the tuning panel on the left.
    pose.translation -= *pose.right() * (default_distance * 0.14);
    let mut transform = world
        .get_mut::<Transform>(preview.camera)
        .ok_or("Удалена камера витрины")?;
    *transform = pose;

    if let Some(pending) = &preview.pending {
        if matches!(
            world
                .resource::<AssetServer>()
                .get_load_state(pending.handle.id()),
            Some(LoadState::Failed(_))
        ) {
            return Err("Не удалось загрузить GLB витрины".into());
        }
        if world.get::<Ready>(pending.root).is_some() {
            // Recheck source bytes at both request and readiness. Content-hash
            // asset paths avoid aliasing one loaded path to two published sets.
            let model = match &pending.kind {
                Kind::Stock => &gallery.catalog.stock,
                Kind::Vehicle { id } => &gallery.catalog.entry(id)?.stock,
                Kind::Part { id, .. } => gallery
                    .catalog
                    .parts
                    .get(id)
                    .ok_or("Нет проверенной детали")?,
            };
            gallery.catalog.recheck(model)?;
            let nodes = validate_instance(world, pending.root, model)?;
            let root = pending.root;
            let kind = pending.kind.clone();
            match kind {
                Kind::Stock => {
                    world
                        .entity_mut(root)
                        .insert(Visibility::Inherited)
                        .remove::<Loading>();
                    preview.stock = Some(Stock { root, nodes });
                }
                Kind::Vehicle { id } => {
                    let accepted = stock_loadout(gallery.catalog.entry(&id)?)?;
                    let (_, old_distance) =
                        super::stock_framing(gallery.catalog.stock.metadata.bounds);
                    gallery.catalog.activate(&id)?;
                    let (_, distance) = super::stock_framing(gallery.catalog.stock.metadata.bounds);
                    if distance != old_distance {
                        gallery.distance = distance;
                    }
                    replace_stock(world, preview, root, nodes);
                    gallery.loadout = accepted;
                    gallery.paint_rgb = None;
                    gallery.paint_edited = false;
                }
                Kind::Part { slot, id } => {
                    let part = gallery.catalog.part(&id)?;
                    let mut accepted = gallery.loadout.clone();
                    accepted
                        .install(&id, &gallery.catalog.definitions)
                        .map_err(|e| e.to_string())?;
                    let stock = preview
                        .stock
                        .as_ref()
                        .ok_or("Штатная модель ещё не готова")?;
                    let replacement_roots = part
                        .replace_nodes
                        .iter()
                        .map(|name| {
                            stock
                                .nodes
                                .get(name)
                                .copied()
                                .ok_or_else(|| format!("Нет штатного узла {name}"))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    commit(world, preview, slot, root, &replacement_roots)?;
                    gallery.loadout = accepted;
                }
            }
            preview.pending = None;
            gallery.error = None;
        } else if pending.started.elapsed() > LOAD_TIMEOUT {
            return Err("Истёк срок загрузки GLB витрины".into());
        }
        // A ready scene is committed once; a UI request never races that commit.
        return Ok(());
    }

    if let Some(id) = gallery.vehicle_request.take() {
        gallery.catalog.verify_selection(&id)?;
        let entry = gallery.catalog.entry(&id)?;
        entry.recheck(&entry.stock)?;
        preview.pending = Some(load(
            world,
            preview.container,
            &entry.stock,
            Kind::Vehicle { id },
        )?);
        return Ok(());
    }

    if let Some((slot, id)) = gallery.request.take() {
        let stock = preview
            .stock
            .as_ref()
            .ok_or("Штатная модель не загружена")?;
        if let Some(id) = id {
            let part = gallery.catalog.part(&id)?;
            let mount = *stock
                .nodes
                .get(&part.mount)
                .ok_or("Нет живого узла крепления")?;
            let model = gallery
                .catalog
                .parts
                .get(&id)
                .ok_or("Нет проверенной GLB детали")?;
            gallery.catalog.recheck(model)?;
            preview.pending = Some(load(world, mount, model, Kind::Part { slot, id })?);
        } else {
            uninstall(world, preview, slot);
            gallery.loadout.remove(slot);
            gallery.error = None;
        }
    }
    Ok(())
}

fn replace_stock(
    world: &mut World,
    preview: &mut Preview,
    root: Entity,
    nodes: BTreeMap<String, Entity>,
) {
    // Every installed part is below an old stock mount. Removing that tree also
    // removes pending renderer children; never carry replacement flags to H-1.
    if let Some(old) = preview.stock.take() {
        world.despawn(old.root);
    }
    preview.installed.clear();
    world
        .entity_mut(root)
        .insert(Visibility::Inherited)
        .remove::<Loading>();
    preview.stock = Some(Stock { root, nodes });
}

fn spawn(world: &mut World, stock: &VerifiedModel) -> Result<Preview> {
    if !world.contains_resource::<AssetServer>()
        || !world.contains_resource::<Assets<Mesh>>()
        || !world.contains_resource::<Assets<Image>>()
        || !world.contains_resource::<Assets<StandardMaterial>>()
    {
        return Err("Нет загрузчика ресурсов витрины".into());
    }
    let container = world
        .spawn((
            Name::new("Vehicle gallery (local preview)"),
            Transform::default(),
            Visibility::Inherited,
        ))
        .id();
    let camera = spawn_studio_camera(world, container);
    let floor_mesh = world
        .resource_mut::<Assets<Mesh>>()
        .add(Plane3d::default().mesh().size(140.0, 140.0));
    let floor_material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(StandardMaterial {
            base_color: Color::srgb(0.30, 0.33, 0.36),
            perceptual_roughness: 0.86,
            ..default()
        });
    world.spawn((
        Mesh3d(floor_mesh),
        MeshMaterial3d(floor_material),
        Transform::from_xyz(0.0, -0.006, 0.0),
        RenderLayers::layer(LAYER),
        ChildOf(container),
    ));
    spawn_studio_lights(world, container);
    let pending = match load(world, container, stock, Kind::Stock) {
        Ok(pending) => pending,
        Err(error) => {
            world.despawn(container);
            return Err(error);
        }
    };
    Ok(Preview {
        container,
        camera,
        stock: None,
        pending: Some(pending),
        installed: BTreeMap::new(),
    })
}

fn spawn_studio_camera(world: &mut World, container: Entity) -> Entity {
    // Reflected radiance gives flat metallic panels a broad soft source.
    // A neutral fill from below also reaches the original exhaust finish.
    let environment = EnvironmentMapLight::hemispherical_gradient(
        &mut world.resource_mut::<Assets<Image>>(),
        LinearRgba::WHITE,
        LinearRgba::rgb(0.76, 0.76, 0.76),
        LinearRgba::rgb(0.45, 0.45, 0.45),
    )
    .with_intensity(4_800.0);

    world
        .spawn((
            Camera3d::default(),
            GalleryCamera,
            Camera {
                order: 100,
                clear_color: ClearColorConfig::Custom(Color::srgb(0.065, 0.078, 0.095)),
                ..default()
            },
            Projection::Perspective(PerspectiveProjection {
                fov: 42_f32.to_radians(),
                near: 0.05,
                far: 100.0,
                ..default()
            }),
            Exposure { ev100: 12.4 },
            Tonemapping::AcesFitted,
            DebandDither::Disabled,
            ShadowFilteringMethod::Gaussian,
            AmbientLight {
                color: Color::srgb(0.89, 0.92, 1.0),
                brightness: 400.0,
                ..default()
            },
            environment,
            RenderLayers::layer(LAYER),
            Transform::default(),
            ChildOf(container),
        ))
        .id()
}

fn spawn_studio_lights(world: &mut World, container: Entity) {
    world.spawn((
        DirectionalLight {
            illuminance: 17_000.0,
            color: Color::srgb(1.0, 0.94, 0.87),
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-3.0, 6.0, -4.0).looking_at(Vec3::ZERO, Vec3::Y),
        RenderLayers::layer(LAYER),
        ChildOf(container),
    ));
    // Low cross-fill reaches long bodies and lower panels without adding
    // shadow maps. Keep the roof and floor dominated by the overhead key.
    for side in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z] {
        world.spawn((
            DirectionalLight {
                illuminance: 3_000.0,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_translation(side * 4.0 - Vec3::Y).looking_at(Vec3::ZERO, Vec3::Y),
            RenderLayers::layer(LAYER),
            ChildOf(container),
        ));
    }
}

fn load(world: &mut World, parent: Entity, model: &VerifiedModel, kind: Kind) -> Result<Pending> {
    if world.get_entity(parent).is_err() {
        return Err("Удалён родитель модели витрины".into());
    }
    let handle: Handle<WorldAsset> = world
        .resource::<AssetServer>()
        .load(format!("{}#Scene0", model.metadata.path));
    let root = world
        .spawn((
            WorldAssetRoot(handle.clone()),
            Loading,
            Transform::default(),
            Visibility::Hidden,
            RenderLayers::layer(LAYER),
            ChildOf(parent),
        ))
        .id();
    Ok(Pending {
        root,
        handle,
        started: Instant::now(),
        kind,
    })
}

pub(super) fn descendants(world: &World, root: Entity) -> Result<Vec<Entity>> {
    let mut todo = vec![root];
    let mut result = Vec::new();
    while let Some(entity) = todo.pop() {
        if result.len() >= manifest::MAX_NODES * 4 {
            return Err("Сцена витрины слишком велика".into());
        }
        result.push(entity);
        if let Some(children) = world.get::<Children>(entity) {
            todo.extend(children.iter());
        }
    }
    Ok(result)
}

fn validate_instance(
    world: &mut World,
    root: Entity,
    model: &VerifiedModel,
) -> Result<BTreeMap<String, Entity>> {
    let entities = descendants(world, root)?;
    let nodes = verified_nodes(world, root, model, &entities)?;
    // RenderLayers is not inherited in Bevy.
    for entity in entities {
        world.entity_mut(entity).insert(RenderLayers::layer(LAYER));
    }
    Ok(nodes)
}

pub(super) fn verified_nodes(
    world: &World,
    root: Entity,
    model: &VerifiedModel,
    entities: &[Entity],
) -> Result<BTreeMap<String, Entity>> {
    // Bevy's glTF importer inserts one identity Scene0 wrapper around the
    // authored root. The other parent relationships stay exactly as authored.
    let scene = world
        .get::<Children>(root)
        .filter(|children| children.len() == 1)
        .and_then(|children| children.iter().next())
        .ok_or("Нет единственной обёртки сцены GLB")?;
    if world.get::<Name>(scene).map(Name::as_str) != Some("Scene0")
        || world.get::<Mesh3d>(scene).is_some()
        || world
            .get::<Children>(scene)
            .is_none_or(|children| children.len() != 1)
        || !world
            .get::<Transform>(scene)
            .is_some_and(|pose| local_pose_matches(pose, Vec3::ZERO))
    {
        return Err("Обёртка сцены GLB не соответствует контракту".into());
    }
    let mut nodes = BTreeMap::new();
    for &entity in entities {
        if let Some(name) = world.get::<Name>(entity)
            && model.nodes.contains_key(name.as_str())
            && nodes.insert(name.to_string(), entity).is_some()
        {
            return Err("Повтор фактического узла GLB".into());
        }
    }
    if nodes.len() != model.nodes.len() {
        return Err("Не все объявленные узлы загружены".into());
    }
    for (name, expected) in &model.nodes {
        let entity = *nodes.get(name).ok_or("Нет узла GLB")?;
        let transform = world.get::<Transform>(entity).ok_or("Нет transform узла")?;
        let parent = expected
            .parent
            .as_ref()
            .and_then(|name| nodes.get(name))
            .copied()
            .unwrap_or(scene);
        if world.get::<ChildOf>(entity).map(ChildOf::parent) != Some(parent)
            || !local_pose_matches(transform, expected.translation)
        {
            return Err(format!(
                "Фактический pivot/родитель узла {name} отличается от проверенного GLB"
            ));
        }
        if expected.mesh
            && !world
                .get::<Children>(entity)
                .is_some_and(|children| children.iter().any(|e| world.get::<Mesh3d>(e).is_some()))
        {
            return Err(format!("Нет загруженной геометрии узла {name}"));
        }
    }
    Ok(nodes)
}

fn local_pose_matches(pose: &Transform, translation: Vec3) -> bool {
    pose.translation.distance(translation) <= 1e-5
        && pose.scale.distance(Vec3::ONE) <= 1e-6
        && pose.rotation.is_normalized()
        && pose.rotation.angle_between(Quat::IDENTITY) <= 1e-6
}

fn uninstall(world: &mut World, preview: &mut Preview, slot: TuningSlot) {
    if let Some(installed) = preview.installed.remove(&slot) {
        restore(world, installed.hidden);
        world.despawn(installed.root);
    }
}

/// Complete all fallible validation before touching the currently displayed set.
fn commit(
    world: &mut World,
    preview: &mut Preview,
    slot: TuningSlot,
    root: Entity,
    replacement_roots: &[Entity],
) -> Result {
    if world.get_entity(root).is_err() {
        return Err("Удалена новая деталь".into());
    }
    let targets = replacement_targets(world, replacement_roots)?;
    if targets.contains(&root) {
        return Err("Крепление детали попало в заменяемую геометрию".into());
    }
    uninstall(world, preview, slot);
    let hidden = hide(world, targets);
    world
        .entity_mut(root)
        .insert(Visibility::Inherited)
        .remove::<Loading>();
    preview.installed.insert(slot, Installed { root, hidden });
    Ok(())
}

pub(super) fn replacement_targets(
    world: &World,
    replacement_roots: &[Entity],
) -> Result<Vec<Entity>> {
    let mut targets = Vec::new();
    for &replaced in replacement_roots {
        if world.get_entity(replaced).is_err() {
            return Err("Удалена штатная деталь".into());
        }
        targets.extend(descendants(world, replaced)?);
    }
    targets.sort_unstable();
    targets.dedup();
    Ok(targets)
}

pub(super) fn hide(world: &mut World, targets: Vec<Entity>) -> Vec<(Entity, Visibility)> {
    targets
        .into_iter()
        .filter_map(|entity| {
            let prior = world
                .get::<Visibility>(entity)
                .copied()
                .unwrap_or(Visibility::Inherited);
            world
                .get_entity_mut(entity)
                .ok()?
                .insert(Visibility::Hidden);
            Some((entity, prior))
        })
        .collect()
}

pub(super) fn restore(world: &mut World, hidden: Vec<(Entity, Visibility)>) {
    for (entity, visibility) in hidden {
        if let Ok(mut entity) = world.get_entity_mut(entity) {
            entity.insert(visibility);
        }
    }
}
