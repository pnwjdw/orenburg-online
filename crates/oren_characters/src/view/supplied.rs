//! The authored geometry follows the shared player graph through its own native bones.

use super::{
    AnimationPreview, CharacterAssets, CharacterPlayback, CharacterViewFrame, CharacterVisual,
    SurfaceScene, assets, models::ModelInstance,
};
use crate::animation::{Definition, Layer, Role, locomotion::MotionKey};
use crate::supplied_skins::{Source, sources};
use bevy::{
    animation::AnimatedBy,
    gltf::{Gltf, GltfLoaderSettings, GltfSkinnedMeshBoundsPolicy},
    mesh::{VertexAttributeValues, skinning::SkinnedMesh},
    prelude::*,
    render::batching::NoAutomaticBatching,
    world_serialization::WorldInstanceReady,
};
use oren_shared::skins::SkinId;
use std::{collections::BTreeMap, f32::consts::FRAC_PI_2};

mod retarget;
mod soles;
pub(super) use retarget::BindJoint;
use retarget::Retarget;

pub(super) struct NativeSkin {
    definition: &'static Source,
    verified: std::sync::OnceLock<bool>,
}

impl NativeSkin {
    pub(super) fn height(&self) -> f32 {
        self.definition.height
    }

    pub(super) fn verify(&self) -> bool {
        *self.verified.get_or_init(|| {
            if let Err(error) = assets::verify(self.definition.path, self.definition.sha) {
                warn!("Исходный скин {}: {error}", self.definition.id);
                return false;
            }
            true
        })
    }
}

pub(super) fn register(assets: &mut CharacterAssets) {
    for source in sources() {
        let Some(id) = SkinId::new(source.skin_id) else {
            continue;
        };
        assets.native_skins.insert(
            id,
            NativeSkin {
                definition: source,
                verified: std::sync::OnceLock::new(),
            },
        );
    }
}

#[derive(Component)]
pub(super) struct NativeModel {
    driver: [Entity; 65],
}

#[derive(Component)]
pub(super) struct NativeScene {
    model: Entity,
    definition: &'static Source,
    metadata: Handle<Gltf>,
}

#[derive(Component)]
struct SkinRig {
    entities: [Entity; 32],
    retarget: Retarget,
    feet: soles::Feet,
}

pub(super) struct NativeHead {
    pub scene: Entity,
    pub bone: Entity,
    pub source: &'static Source,
}

pub(super) fn head(world: &World, model: Entity) -> Option<NativeHead> {
    for scene in world.get::<Children>(model)?.iter() {
        let Some(instance) = world.get::<NativeScene>(scene) else {
            continue;
        };
        if instance.model != model {
            continue;
        }
        let rig = world.get::<SkinRig>(scene)?;
        let bone = rig.entities.iter().copied().find(|&entity| {
            world
                .get::<Name>(entity)
                .is_some_and(|name| name.as_str() == "-Head")
        })?;
        return Some(NativeHead {
            scene,
            bone,
            source: instance.definition,
        });
    }
    None
}

/// Read the propagated world matrices of one verified original skin's joints.
/// Call after transform propagation for evidence from the frame being rendered.
pub fn native_support_joint_world_matrices(
    world: &World,
    active_model: Entity,
    expected_sha256: &str,
    joint_names: &[String; 32],
) -> Result<[Mat4; 32], String> {
    let scenes = world
        .get::<Children>(active_model)
        .ok_or("У исходного скина нет дочерней сцены")?;
    let mut matching = scenes.iter().filter_map(|entity| {
        let scene = world.get::<NativeScene>(entity)?;
        (scene.model == active_model && scene.definition.sha == expected_sha256).then_some(entity)
    });
    let scene = matching
        .next()
        .ok_or("Не найдена сцена заданного SHA исходного скина")?;
    if matching.next().is_some() {
        return Err("Несколько сцен с заданным SHA исходного скина".into());
    }
    let rig = world
        .get::<SkinRig>(scene)
        .ok_or("Исходный риг ещё не привязан")?;
    let mut matrices = [Mat4::IDENTITY; 32];
    for (matrix, name) in matrices.iter_mut().zip(joint_names) {
        let mut joints = rig.entities.iter().copied().filter(|&entity| {
            world
                .get::<Name>(entity)
                .is_some_and(|entity_name| entity_name.as_str() == name.as_str())
        });
        let joint = joints
            .next()
            .ok_or_else(|| format!("Нет исходного сустава {name}"))?;
        if joints.next().is_some() {
            return Err(format!("Неоднозначное имя исходного сустава {name}"));
        }
        *matrix = world
            .get::<GlobalTransform>(joint)
            .ok_or_else(|| format!("Нет отрисованной матрицы исходного сустава {name}"))?
            .to_matrix();
        if !matrix.is_finite() {
            return Err(format!(
                "Неконечная отрисованная матрица исходного сустава {name}"
            ));
        }
    }
    Ok(matrices)
}
#[derive(Resource, Default)]
pub(super) struct NativeMeshes(BTreeMap<AssetId<Mesh>, AssetId<Mesh>>);

impl CharacterAssets {
    pub(super) fn store_canonical_driver(
        &mut self,
        joints: &[super::directional::RigJoint],
        armature: Transform,
    ) {
        self.driver_frame = armature;
        self.driver_bind = joints
            .iter()
            .map(|joint| BindJoint {
                name: joint.name.clone(),
                parent: joint.parent,
                local: joint.bind.to_matrix(),
            })
            .collect();
    }
}

pub(super) fn spawn(
    commands: &mut Commands,
    assets: &CharacterAssets,
    model: Entity,
    owner: Entity,
    native: &NativeSkin,
    server: &AssetServer,
) {
    let armature = commands
        .spawn((Name::new("Armature"), assets.driver_frame, ChildOf(model)))
        .id();
    let mut driver = [Entity::PLACEHOLDER; 65];
    for (index, bone) in assets.driver_bind.iter().enumerate() {
        let parent = bone.parent.map_or(armature, |parent| driver[parent]);
        let target = assets.targets[&bone.name];
        driver[index] = commands
            .spawn((
                Name::new(bone.name.clone()),
                assets.bind_pose[&target],
                target,
                AnimatedBy(owner),
                ChildOf(parent),
            ))
            .id();
    }
    commands.entity(model).insert(NativeModel { driver });
    commands.spawn((
        Transform::from_xyz(0.0, native.definition.floor_offset, 0.0)
            .with_rotation(Quat::from_rotation_y(FRAC_PI_2)),
        Visibility::Inherited,
        NativeScene {
            model,
            definition: native.definition,
            metadata: load_supplied_gltf(server, native.definition.path),
        },
        ChildOf(model),
    ));
}

/// Load the authored glTF once. Instantiate the scene from its returned handle.
pub fn load_supplied_gltf(server: &AssetServer, path: &'static str) -> Handle<Gltf> {
    server
        .load_builder()
        .with_settings(|settings: &mut GltfLoaderSettings| {
            settings.skinned_mesh_bounds_policy =
                Some(GltfSkinnedMeshBoundsPolicy::NoFrustumCulling);
        })
        .load(path)
}

pub(super) fn instantiate_loaded_scenes(
    mut commands: Commands,
    gltfs: Option<Res<Assets<Gltf>>>,
    scenes: Query<(Entity, &NativeScene), Without<WorldAssetRoot>>,
) {
    let Some(gltfs) = gltfs else { return };
    for (entity, scene) in &scenes {
        if let Some(asset) = gltfs.get(&scene.metadata)
            && let Some(scene) = asset.scenes.first()
        {
            commands
                .entity(entity)
                .insert(WorldAssetRoot(scene.clone()));
        }
    }
}

pub(super) fn on_ready(
    event: On<WorldInstanceReady>,
    mut commands: Commands,
    scenes: Query<&NativeScene>,
) {
    if let Ok(scene) = scenes.get(event.entity) {
        let root = event.entity;
        let model = scene.model;
        let definition = scene.definition;
        commands.queue(move |world: &mut World| {
            if let Err(error) = bind(world, root, model, definition) {
                warn!("Исходный скин {}: {error}", definition.id);
            }
        });
    }
}

/// Omit a redundant white tint on an original skinned mesh.
/// Nonuniform authored colours stay attached to the original mesh.
pub fn mesh_without_neutral_vertex_color(mesh: &Mesh) -> Option<Mesh> {
    let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
    else {
        return None;
    };
    if colors.len() != mesh.count_vertices() || colors.iter().any(|color| *color != [1.0; 4]) {
        return None;
    }
    let mut prepared = mesh.clone();
    prepared.remove_attribute(Mesh::ATTRIBUTE_COLOR);
    Some(prepared)
}

fn bind(world: &mut World, scene: Entity, model: Entity, source: &Source) -> Result<(), String> {
    if world.get::<NativeModel>(model).is_none() {
        return Err("Модель сменена до загрузки".into());
    }
    let mut nodes = Vec::with_capacity(48);
    nodes.push(scene);
    let mut meshes = Vec::new();
    let mut raw_joints: Option<Vec<Entity>> = None;
    let mut cursor = 0;
    while let Some(&entity) = nodes.get(cursor) {
        cursor += 1;
        if cursor > 128 {
            return Err("Исходное дерево содержит слишком много узлов".into());
        }
        if let Some(children) = world.get::<Children>(entity) {
            nodes.extend(children.iter());
        }
        let (Some(mesh), Some(skin)) = (
            world.get::<Mesh3d>(entity),
            world.get::<SkinnedMesh>(entity),
        ) else {
            continue;
        };
        if raw_joints
            .as_ref()
            .is_some_and(|joints| joints != &skin.joints)
        {
            return Err("Исходные меши используют разные списки костей".into());
        }
        raw_joints.get_or_insert_with(|| skin.joints.clone());
        meshes.push((entity, mesh.0.clone()));
    }
    let raw_joints = raw_joints.ok_or("Нет исходного скелета")?;
    let entities = nodes
        .into_iter()
        .filter(|entity| raw_joints.contains(entity))
        .collect::<Vec<_>>();
    let entities: [Entity; 32] = entities
        .try_into()
        .map_err(|_| "Ожидались 32 кости исходного скина")?;
    let (mut joints, mut root_frame) = (Vec::with_capacity(32), Mat4::IDENTITY);
    let mut roots = 0;
    for (index, &entity) in entities.iter().enumerate() {
        let parent = world
            .get::<ChildOf>(entity)
            .ok_or("У кости нет родителя")?
            .parent();
        let parent_index = entities[..index]
            .iter()
            .position(|&candidate| candidate == parent);
        if parent_index.is_none() {
            roots += 1;
            let mut ancestor = parent;
            let mut complete = false;
            for _ in 0..16 {
                if ancestor == scene {
                    complete = true;
                    break;
                }
                let local = world
                    .get::<Transform>(ancestor)
                    .ok_or("Нет преобразования обёртки")?
                    .to_matrix();
                root_frame = local * root_frame;
                ancestor = world
                    .get::<ChildOf>(ancestor)
                    .ok_or("Потерян родитель обёртки")?
                    .parent();
            }
            if !complete || roots != 1 {
                return Err("Нужен один корень исходного рига".into());
            }
        }
        let name = world
            .get::<Name>(entity)
            .ok_or("Кость исходного рига без имени")?;
        let local = world
            .get::<Transform>(entity)
            .ok_or("Кость без опорной позы")?
            .to_matrix();
        joints.push(BindJoint {
            name: name.as_str().to_owned(),
            parent: parent_index,
            local,
        });
    }
    let assets = world.resource::<CharacterAssets>();
    let retarget = Retarget::build(
        &assets.driver_bind,
        &joints,
        assets.driver_frame.to_matrix(),
        root_frame,
    )?;
    let feet = soles::Feet::read(world, &meshes, &raw_joints, &entities, &joints, root_frame)?;
    let mut triangles = 0;
    let mut updates = Vec::with_capacity(meshes.len());
    for (entity, handle) in meshes {
        let assets = world.resource::<Assets<Mesh>>();
        let mesh = assets.get(&handle).ok_or("Исходный меш не загружен")?;
        triangles += mesh.indices().ok_or("Нет исходного буфера индексов")?.len() / 3;
        let cached = world
            .resource::<NativeMeshes>()
            .0
            .get(&handle.id())
            .copied();
        if let Some(id) = cached
            && let Some(prepared) = world.resource_mut::<Assets<Mesh>>().get_strong_handle(id)
        {
            updates.push((entity, prepared));
            continue;
        }
        let prepared = world
            .resource::<Assets<Mesh>>()
            .get(&handle)
            .and_then(mesh_without_neutral_vertex_color);
        let replacement = if let Some(mesh) = prepared {
            let replacement = world.resource_mut::<Assets<Mesh>>().add(mesh);
            world.resource_scope(|world, mut registry: Mut<NativeMeshes>| {
                let assets = world.resource::<Assets<Mesh>>();
                registry.0.retain(|_, id| assets.get(*id).is_some());
                registry.0.insert(handle.id(), replacement.id());
            });
            replacement
        } else {
            handle
        };
        updates.push((entity, replacement));
    }
    if triangles != source.triangles {
        return Err("Сумма исходных граней скина не совпала".into());
    }
    for (entity, mesh) in updates {
        world
            .entity_mut(entity)
            .insert((Mesh3d(mesh), NoAutomaticBatching));
    }
    world.entity_mut(scene).insert(SkinRig {
        entities,
        retarget,
        feet,
    });
    if let Some(index) = joints.iter().position(|joint| joint.name == "-Pelvis") {
        world
            .entity_mut(model)
            .insert(super::seating::SeatPelvis(entities[index]));
    }
    world
        .get_mut::<ModelInstance>(model)
        .ok_or("Потеряна модель-родитель")?
        .bound = true;
    if let Ok(fit) = super::accessories::measure_eyewear(world, model) {
        world
            .entity_mut(model)
            .insert(super::accessories::NativeFaceFit(fit));
    }
    Ok(())
}

fn stationary_inset_weight(world: &World, owner: Entity, speed: f32) -> f32 {
    let Some(playback) = world.get::<CharacterPlayback>(owner) else {
        return 0.0;
    };
    let idle_speed = world
        .get_resource::<Definition>()
        .map_or(0.12, |definition| definition.idle_speed_mps);
    if speed > idle_speed
        || world.get::<AnimationPreview>(owner).is_some()
        || playback.seat_animation().is_some()
        || playback.air().role().is_some()
        || playback
            .layer_states()
            .any(|action| action.layer == Layer::Legs && action.weight > 0.0)
    {
        return 0.0;
    }
    let idle = playback
        .legs_weights()
        .get(&MotionKey::Stationary(Role::Idle))
        .copied()
        .unwrap_or_default();
    let blend = ((idle - 0.8) * 5.0).clamp(0.0, 1.0);
    blend * blend * (3.0 - 2.0 * blend)
}

pub(super) fn pose(world: &mut World) {
    let models = world
        .query::<(Entity, &NativeScene, &SkinRig)>()
        .iter(world)
        .map(|(entity, scene, _)| (entity, scene.model))
        .collect::<Vec<_>>();
    for (scene, model) in models {
        let Some(instance) = world.get::<ModelInstance>(model) else {
            continue;
        };
        let Some(driver) = world.get::<NativeModel>(model) else {
            continue;
        };
        let Some(rig) = world.get::<SkinRig>(scene) else {
            continue;
        };
        let entities = rig.entities;
        let mut input = [Mat4::IDENTITY; 65];
        if driver
            .driver
            .iter()
            .zip(&mut input)
            .any(|(&entity, local)| {
                let Some(transform) = world.get::<Transform>(entity) else {
                    return true;
                };
                *local = transform.to_matrix();
                false
            })
        {
            continue;
        }
        let mut output = [Mat4::IDENTITY; 32];
        rig.retarget.solve(&input, &mut output);
        let grounded = world
            .get::<CharacterVisual>(instance.owner)
            .and_then(|owner| {
                world
                    .resource::<CharacterViewFrame>()
                    .0
                    .iter()
                    .find(|snapshot| snapshot.identity.entity == owner.id && snapshot.grounded)
            });
        if let Some(snapshot) = grounded
            && let Some(support) = snapshot.ground_support.and_then(|hit| hit.surface)
            && let (Some(owner_transform), Some(model_transform), Some(scene_transform)) = (
                world.get::<Transform>(instance.owner),
                world.get::<Transform>(model),
                world.get::<Transform>(scene),
            )
        {
            let world_from_native = owner_transform.to_matrix()
                * model_transform.to_matrix()
                * scene_transform.to_matrix();
            let speed = Vec2::new(snapshot.velocity[0], snapshot.velocity[2]).length();
            rig.feet.correct(
                &mut output,
                world_from_native,
                world.resource::<SurfaceScene>(),
                support,
                stationary_inset_weight(world, instance.owner, speed),
            );
        }
        for (entity, local) in entities.into_iter().zip(output) {
            if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                *transform = Transform::from_matrix(local);
            }
        }
    }
}
