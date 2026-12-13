//! Загрузка скинов и сцена предпросмотра в галерее.

mod framing;
pub(crate) mod gallery;
mod ifp_bank_preview;
mod ifp_bank_reader;
mod motion_bank_preview;
mod motion_bank_reader;
mod motion_bank_retarget;

use bevy::{
    animation::graph::AnimationNodeIndex,
    asset::LoadState,
    camera::visibility::RenderLayers,
    gltf::{Gltf, gltf::Gltf as SourceGltf},
    mesh::skinning::SkinnedMesh,
    prelude::*,
    render::batching::NoAutomaticBatching,
    world_serialization::WorldInstanceReady,
};
use oren_characters::supplied_skins::{ACCDGIRL, Source, sources};
use oren_characters::view::{load_supplied_gltf, mesh_without_neutral_vertex_color};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const LAYER: usize = 30;
const CLIPS: [&str; 20] = [
    "cry",
    "laugh",
    "happy",
    "cool",
    "inlove",
    "mindblown",
    "getovations",
    "facepalm",
    "think",
    "strength",
    "evillaugh",
    "sad",
    "negative",
    "boring",
    "profitlaugh",
    "clown",
    "jerkthrow",
    "CAR_sit",
    "CAR_getin_LHS",
    "CAR_getout_LHS",
];

fn embedded_clips(source: &Source) -> &'static [&'static str] {
    if source.has_embedded_clips() {
        &CLIPS
    } else {
        &[]
    }
}

// У этих материалов нет текстуры, белый цвет задан в самой модели.
const REVIEWED_WHITE_MATERIALS: [(&str, &str); 3] = [
    (
        "564d23ceaaf5dcc4e29467d37f599263161553a51ec0f383f2bd06377d44d93d",
        "MI_unnamed_7",
    ),
    (
        "8590d4c76776ea6702ea8534a7c196c87f52f441c02f1356b9d1987223c4bb88",
        "MI_unnamed_4",
    ),
    (
        "6ab8583950ad00995df58af31a6bbafeeb79f3154ec9c8ddd90c415d0b3c44eb",
        "MI_unnamed_5",
    ),
];

fn load_bounds(root: &Path, source: &Source) -> Result<framing::Bounds> {
    let assets = root.join("assets").canonicalize()?;
    let file = assets.join(source.path).canonicalize()?;
    if !assets.starts_with(root) || !file.starts_with(&assets) {
        return Err("Исходный скин находится вне каталога игры".into());
    }
    let mut bytes = Vec::new();
    File::open(file)?
        .take(source.bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != source.bytes || format!("{:x}", Sha256::digest(&bytes)) != source.sha {
        return Err("Файл скина не совпадает с каталогом".into());
    }
    let authored = SourceGltf::from_slice(&bytes)?;
    let mut solids = BTreeSet::new();
    for material in authored.materials() {
        let pbr = material.pbr_metallic_roughness();
        if pbr.base_color_texture().is_some() {
            continue;
        }
        let name = material
            .name()
            .ok_or("Безымянная поверхность исходного скина")?;
        let color = pbr.base_color_factor();
        if (color == [1.0; 4] && !REVIEWED_WHITE_MATERIALS.contains(&(source.sha, name)))
            || color.into_iter().any(|value| !(0.0..=1.0).contains(&value))
            || !solids.insert(name)
        {
            return Err("Некорректный материал скина без текстуры".into());
        }
    }
    framing::Bounds::from_model(&authored, studio_transform(source))
}

#[derive(Component)]
struct PendingSkin;

#[derive(Component)]
struct ReadySkin;

fn scene_ready(
    event: On<WorldInstanceReady>,
    pending: Query<(), With<PendingSkin>>,
    mut commands: Commands,
) {
    if pending.contains(event.entity) {
        commands.entity(event.entity).insert(ReadySkin);
    }
}

struct Preview {
    id: &'static str,
    bounds: framing::Bounds,
    owner: Entity,
    asset: Handle<Gltf>,
    scene: Entity,
    camera: Entity,
}

impl Preview {
    fn is_ready(&self, world: &World) -> bool {
        world.get::<ReadySkin>(self.scene).is_some()
            && world.resource::<Assets<Gltf>>().contains(self.asset.id())
    }

    fn poll_scene(&self, world: &mut World) -> Result<bool> {
        if self.is_ready(world) {
            return Ok(true);
        }
        if matches!(
            world.resource::<AssetServer>().get_load_state(&self.asset),
            Some(LoadState::Failed(_))
        ) {
            return Err("Bevy не загрузил исходный GLB скина".into());
        }
        if world.get::<WorldAssetRoot>(self.scene).is_none()
            && let Some(asset) = world.resource::<Assets<Gltf>>().get(&self.asset)
        {
            let scene = asset
                .scenes
                .first()
                .ok_or("В исходном GLB нет сцены")?
                .clone();
            world.entity_mut(self.scene).insert(WorldAssetRoot(scene));
        }
        Ok(false)
    }
}

struct ReadyPreview {
    player: Entity,
    nodes: Vec<(AnimationNodeIndex, f32)>,
    mesh_entities: Vec<Entity>,
    bind: Vec<(Entity, Transform)>,
}

impl ReadyPreview {
    fn restore_bind(&self, world: &mut World) -> Result {
        for &(entity, transform) in &self.bind {
            *world
                .get_mut::<Transform>(entity)
                .ok_or("Кость скина недоступна")? = transform;
        }
        Ok(())
    }
}

fn spawn(world: &mut World, source: &Source, bounds: framing::Bounds) -> Preview {
    let asset = load_supplied_gltf(world.resource::<AssetServer>(), source.path);
    let owner = world
        .spawn((Transform::IDENTITY, Visibility::Inherited))
        .id();
    let scene = world
        .spawn((
            studio_transform(source),
            Visibility::Hidden,
            PendingSkin,
            ChildOf(owner),
        ))
        .id();
    let camera = world
        .spawn((
            Camera3d::default(),
            crate::vehicle_gallery::GalleryCamera,
            Camera {
                order: 101,
                clear_color: ClearColorConfig::Custom(Color::srgb(0.10, 0.12, 0.15)),
                ..default()
            },
            Projection::Perspective(PerspectiveProjection {
                fov: framing::FIELD_OF_VIEW,
                ..default()
            }),
            AmbientLight {
                color: Color::WHITE,
                brightness: 550.0,
                ..default()
            },
            RenderLayers::layer(LAYER),
            view(false, source),
            ChildOf(owner),
        ))
        .id();
    world.spawn((
        DirectionalLight {
            illuminance: 18_000.0,
            ..default()
        },
        Transform::from_xyz(2.0, 4.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
        RenderLayers::layer(LAYER),
        ChildOf(owner),
    ));
    world.spawn((
        DirectionalLight {
            illuminance: 9_000.0,
            color: Color::srgb(0.92, 0.95, 1.0),
            ..default()
        },
        Transform::from_xyz(-2.0, 3.0, -3.0).looking_at(Vec3::ZERO, Vec3::Y),
        RenderLayers::layer(LAYER),
        ChildOf(owner),
    ));
    Preview {
        id: source.id,
        bounds,
        owner,
        asset,
        scene,
        camera,
    }
}

fn studio_transform(source: &Source) -> Transform {
    Transform::from_xyz(0.0, source.floor_offset, 0.0)
        .with_rotation(Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2))
}

fn view(rear: bool, source: &Source) -> Transform {
    let side = if rear { -1.0 } else { 1.0 };
    let ratio = source.height / ACCDGIRL.height;
    Transform::from_xyz(0.65 * side * ratio, 1.18 * ratio, 3.35 * side * ratio)
        .looking_at(Vec3::new(0.0, 0.89 * ratio, 0.0), Vec3::Y)
}

fn prepare(
    world: &mut World,
    definition: &Source,
    asset: &Handle<Gltf>,
    root: Entity,
) -> Result<ReadyPreview> {
    let source = world
        .resource::<Assets<Gltf>>()
        .get(asset)
        .ok_or("Нет метаданных загруженного исходного скина")?;
    let clip_names = embedded_clips(definition);
    let handles = clip_names
        .iter()
        .map(|name| {
            source
                .named_animations
                .get(*name)
                .cloned()
                .ok_or("Загружена неполная библиотека исходного скина")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if source.animations.len() != clip_names.len() {
        return Err("Не совпало количество клипов исходного скина".into());
    }
    let clips = world.resource::<Assets<AnimationClip>>();
    let durations = handles
        .iter()
        .zip(clip_names.iter().copied())
        .map(|(handle, name)| {
            clips
                .get(handle)
                .map(AnimationClip::duration)
                .filter(|duration| {
                    if name == "CAR_sit" {
                        *duration == 0.0
                    } else {
                        duration.is_finite() && *duration > 0.0
                    }
                })
                .ok_or("Нет длительности исходного клипа")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
    let mut entities = vec![root];
    let mut players = Vec::new();
    let mut triangles = 0;
    let mut mesh_entities = Vec::new();
    let mut bind_joints: Option<Vec<Entity>> = None;
    let mut visited = 0;
    while let Some(entity) = entities.pop() {
        visited += 1;
        if visited > 128 {
            return Err("Превышен размер дерева исходного скина".into());
        }
        if let Some(children) = world.get::<Children>(entity) {
            entities.extend(children.iter());
        }
        if world.get::<AnimationPlayer>(entity).is_some() {
            players.push(entity);
        }
        if let Some(handle) = world.get::<Mesh3d>(entity) {
            let skin = world
                .get::<SkinnedMesh>(entity)
                .ok_or("Исходный меш не использует скелет")?;
            if skin.joints.len() != 32
                || bind_joints
                    .as_ref()
                    .is_some_and(|joints| joints != &skin.joints)
            {
                return Err("У исходных мешей различаются списки костей".into());
            }
            bind_joints.get_or_insert_with(|| skin.joints.clone());
            let mesh = world
                .resource::<Assets<Mesh>>()
                .get(&handle.0)
                .ok_or("Нет исходного меша")?;
            triangles += mesh.indices().ok_or("Нет исходных индексов скина")?.len() / 3;
            if let Some(mesh) = mesh_without_neutral_vertex_color(mesh) {
                let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
                world.entity_mut(entity).insert(Mesh3d(mesh));
            }
            world
                .entity_mut(entity)
                .insert((RenderLayers::layer(LAYER), NoAutomaticBatching));
            mesh_entities.push(entity);
        }
    }
    let player = match players.as_slice() {
        [player] => *player,
        [] if clip_names.is_empty() => {
            world.entity_mut(root).insert(AnimationPlayer::default());
            root
        }
        _ => return Err("Не совпало число проигрывателей исходного скина".into()),
    };
    let bind = bind_joints
        .ok_or("В исходной модели нет скелета")?
        .into_iter()
        .map(|entity| {
            world
                .get::<Transform>(entity)
                .copied()
                .map(|pose| (entity, pose))
                .ok_or("Нет исходной позы кости")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if triangles != definition.triangles || mesh_entities.is_empty() {
        return Err("Геометрия скина не совпадает с каталогом".into());
    }
    world.entity_mut(player).insert(AnimationGraphHandle(graph));
    world.entity_mut(root).insert(Visibility::Inherited);
    Ok(ReadyPreview {
        player,
        nodes: nodes.into_iter().zip(durations).collect(),
        mesh_entities,
        bind,
    })
}
