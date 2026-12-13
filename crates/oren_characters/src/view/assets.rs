//! Verified local character data and one shared graph of authored motion clips.

pub(super) mod demand;

use super::directional::{self, RigJoint};
use super::layer_pose::{LayerPoseLibrary, PoseSource};
use crate::animation::{
    Layer, Role,
    library::{LibraryPolicy, PlaybackPolicy},
    locomotion::{MotionKey, sector_yaw},
};
use bevy::{
    animation::{AnimationTargetId, graph::AnimationNodeIndex},
    gltf::{Gltf, GltfAssetLabel, GltfNode},
    prelude::*,
};
use oren_shared::skins::SkinId;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u16,
    height: f32,
    skins: Vec<Skin>,
    motions: Vec<Motion>,
    bones: Vec<Bone>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Skin {
    id: SkinId,
    name: String,
    model: String,
    height: f32,
    sha256: String,
    #[serde(default)]
    wardrobe: SkinWardrobe,
}

/// One wearable item inside a skin model (garment, pair of shoes, hairstyle).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WardrobeItem {
    /// Stable item identity, e.g. `top/tshirt-212b45`.
    pub id: String,
    /// One worn item per slot: top, legs, shoes, hair, beard.
    pub slot: String,
    /// Body segments fully covered (hidden) while this item is worn.
    pub hides: Vec<String>,
    /// sRGB grey its texture is painted in; colour = linear(chosen) / linear(neutral).
    #[serde(default = "unit")]
    pub neutral: f32,
}

fn unit() -> f32 {
    1.0
}

/// One worn item and its chosen sRGB colour.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Worn {
    /// Wardrobe item id.
    pub id: String,
    /// Chosen sRGB colour; `None` keeps the item's neutral texture.
    #[serde(default)]
    pub color: Option<[f32; 3]>,
}

/// Every item a skin model carries and the outfit it wears by default.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkinWardrobe {
    /// Items present in the model.
    pub items: Vec<WardrobeItem>,
    /// Items (with colours) worn when no explicit outfit is chosen.
    pub outfit: Vec<Worn>,
    /// Appearance morph targets (body shape and face) shared by all parts.
    #[serde(default)]
    pub appearance: AppearanceTargets,
}

/// Appearance shapes of a skin model: names and the verified delta file.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AppearanceTargets {
    /// Shape names (`muscle`, `nose_length`, ...).
    pub targets: Vec<String>,
    /// Prepared shape-delta file next to the skin model.
    #[serde(default)]
    pub file: String,
    /// SHA-256 of that file.
    #[serde(default)]
    pub sha256: String,
    /// Measured facial landmarks (diagnostics).
    #[serde(default)]
    pub face: std::collections::BTreeMap<String, [f32; 3]>,
}

impl SkinWardrobe {
    /// Reject duplicate ids, unknown slots, foreign segments and invalid defaults.
    pub fn validate(&self) -> Result<(), &'static str> {
        const SLOTS: [&str; 6] = ["top", "legs", "shoes", "hat", "hair", "beard"];
        let mut ids = std::collections::BTreeSet::new();
        for item in &self.items {
            if item.id.is_empty()
                || item.id.len() > 64
                || !ids.insert(item.id.as_str())
                || !SLOTS.contains(&item.slot.as_str())
                || item
                    .hides
                    .iter()
                    .any(|name| !name.starts_with("Body:") && !name.starts_with("Item:"))
            {
                return Err("Некорректная вещь гардероба");
            }
        }
        let mut slots = std::collections::BTreeSet::new();
        for worn in &self.outfit {
            let item = self
                .items
                .iter()
                .find(|item| item.id == worn.id)
                .ok_or("Комплект ссылается на неизвестную вещь")?;
            if !slots.insert(item.slot.as_str()) {
                return Err("Две вещи в одном слоте комплекта");
            }
        }
        Ok(())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Motion {
    model: String,
    sha256: String,
    clips: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bone {
    name: String,
    parent: Option<usize>,
    path: Vec<String>,
}

pub(super) struct SkinScene {
    pub scene: Handle<WorldAsset>,
    pub height: f32,
    pub wardrobe: SkinWardrobe,
    /// Appearance deltas per model primitive (GLB primitive order).
    pub shapes: Vec<PrimitiveShapes>,
}

/// Provenance retained only after the prepared GLB passes catalog verification.
pub(super) struct VerifiedSkinSource {
    pub model_path: String,
    pub sha256: String,
}
pub(super) struct MotionClip {
    pub nodes: [AnimationNodeIndex; 4],
    pub duration: f32,
    pub phase_offset: f32,
    pub natural_speed: f32,
    pub role: Role,
}

/// Parameters fixed when a directional clip was derived from its verified source.
#[derive(Clone, Copy, Debug)]
pub struct DirectionalSource {
    /// Game-space yaw applied to the original source's movement frame.
    pub yaw_radians: f32,
    /// Whether the derived curve reads the authored timeline backwards.
    pub reverse: bool,
}

/// Immutable provenance of a production graph leaf, including its actual asset handle.
#[derive(Clone, Debug)]
pub struct CharacterNodeSource {
    /// Canonical prepared source name, before directional derivation.
    pub clip: String,
    /// Exclusive body mask assigned when the graph leaf was created.
    pub layer: Layer,
    /// Derivation parameters, absent for an unchanged authored clip.
    pub directional: Option<DirectionalSource>,
    /// Exact curve asset referenced by the installed graph leaf.
    pub clip_handle: Handle<AnimationClip>,
}
/// Verify and import administrative skins when live snapshots first request them.
#[derive(Resource)]
pub struct SnapshotSkinDemand;

/// Shared, bounded presentation resources; entities own only their pose and playback state.
#[derive(Default, Resource)]
pub struct CharacterAssets {
    snapshot_skin_demand: bool,
    pub(super) skins: BTreeMap<SkinId, SkinScene>,
    pub(super) native_skins: BTreeMap<SkinId, super::supplied::NativeSkin>,
    pub(super) driver_bind: Vec<super::supplied::BindJoint>,
    pub(super) driver_frame: Transform,
    pub(super) skin_sources: BTreeMap<SkinId, VerifiedSkinSource>,
    pub(super) targets: BTreeMap<String, AnimationTargetId>,
    pub(super) banks: Vec<Handle<Gltf>>,
    pub(super) graph: Option<Handle<AnimationGraph>>,
    pub(super) clips: BTreeMap<String, AnimationNodeIndex>,
    pub(super) durations: BTreeMap<String, f32>,
    pub(super) policies: BTreeMap<String, PlaybackPolicy>,
    pub(super) motions: BTreeMap<MotionKey, MotionClip>,
    pub(super) layer_clips: BTreeMap<(String, Layer), AnimationNodeIndex>,
    pub(super) pose_library: Option<LayerPoseLibrary>,
    pub(super) bind_pose: BTreeMap<AnimationTargetId, Transform>,
    node_sources: BTreeMap<AnimationNodeIndex, CharacterNodeSource>,
    bones: Vec<Bone>,
    failure: Option<String>,
}
impl CharacterAssets {
    /// Provenance recorded when this exact production node and clip were created.
    pub fn node_source(&self, node: AnimationNodeIndex) -> Option<&CharacterNodeSource> {
        self.node_sources.get(&node)
    }
    /// Canonical target identity used by the actual graph mask table.
    pub fn target_id(&self, name: &str) -> Option<AnimationTargetId> {
        self.targets.get(name).copied()
    }
    /// A prepared authored clip for diagnostics, gestures and animation previews.
    pub fn clip_node(&self, name: &str) -> Option<AnimationNodeIndex> {
        self.clips.get(name).copied()
    }
    /// Stable names in the shared authored library.
    pub fn clip_names(&self) -> impl Iterator<Item = &str> {
        self.clips.keys().map(String::as_str)
    }
    /// Duration actually loaded by Bevy, rather than an independently copied constant.
    pub fn clip_duration(&self, name: &str) -> Option<f32> {
        self.durations.get(name).copied()
    }
    /// Explicit policy accepted only after the complete canonical source set was verified.
    pub fn clip_policy(&self, name: &str) -> Option<PlaybackPolicy> {
        self.policies.get(name).copied()
    }
    /// Actual graph node for a character's independently masked body section.
    pub fn motion_node(&self, key: MotionKey, layer: Layer) -> Option<AnimationNodeIndex> {
        self.motions
            .get(&key)
            .map(|motion| motion.nodes[layer as usize])
    }
    /// Authored action node restricted to one independent body layer.
    pub fn layer_node(&self, name: &str, layer: Layer) -> Option<AnimationNodeIndex> {
        self.layer_clips.get(&(name.to_owned(), layer)).copied()
    }
    /// Authored role used by a directional or stationary motion node.
    pub fn motion_role(&self, key: MotionKey) -> Option<Role> {
        self.motions.get(&key).map(|motion| motion.role)
    }
    /// Items and default outfit of a verified skin model.
    pub fn wardrobe(&self, skin: SkinId) -> Option<&SkinWardrobe> {
        self.skins.get(&skin).map(|skin| &skin.wardrobe)
    }
    /// Whether this skin uses a supplied native rig with its authored materials.
    pub fn is_supplied_skin(&self, skin: SkinId) -> bool {
        self.native_skins.contains_key(&skin)
    }
    /// Appearance deltas of a verified skin model, per primitive.
    pub fn shapes(&self, skin: SkinId) -> Option<&[PrimitiveShapes]> {
        self.skins.get(&skin).map(|skin| skin.shapes.as_slice())
    }
    /// Verified local scenes for the eager shader warm-up.
    pub fn skin_scenes(&self) -> Vec<Handle<WorldAsset>> {
        if self.snapshot_skin_demand {
            return Vec::new();
        }
        self.skins.values().map(|skin| skin.scene.clone()).collect()
    }
    /// Whether the authored graph has been prepared successfully.
    pub fn ready(&self) -> bool {
        self.graph.is_some() && self.failure.is_none()
    }
    /// Diagnostic for the recovery UI and automatic verification.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}

fn read(path: &Path, maximum: u64) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(maximum + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err("Ресурс персонажа превышает допустимый размер".into());
    }
    Ok(bytes)
}
/// Sparse appearance deltas of one model primitive, per shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrimitiveShapes {
    /// Vertex count the deltas index into.
    pub vertex_count: usize,
    /// Per shape: (vertex index, delta).
    pub shapes: Vec<Vec<(u32, Vec3)>>,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], &'static str> {
        let end = self
            .at
            .checked_add(count)
            .ok_or("Переполнение файла форм")?;
        let slice = self.bytes.get(self.at..end).ok_or("Обрезанный файл форм")?;
        self.at = end;
        Ok(slice)
    }
    fn word(&mut self) -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| "Ширина поля форм")?,
        ))
    }
    fn float(&mut self) -> Result<f32, &'static str> {
        let value = f32::from_bits(self.word()?);
        if value.is_finite() && value.abs() < 0.2 {
            Ok(value)
        } else {
            Err("Недопустимое смещение формы")
        }
    }
}

/// Parse a verified `.shapes` file (written by xtask `outfit/wardrobe.rs`).
pub fn parse_shapes(bytes: &[u8], names: &[String]) -> Result<Vec<PrimitiveShapes>, &'static str> {
    let mut cursor = Cursor { bytes, at: 0 };
    if cursor.take(4)? != b"OSHP" || cursor.word()? != 1 {
        return Err("Не файл форм версии 1");
    }
    let count = cursor.word()? as usize;
    if count != names.len() || count > 64 {
        return Err("Число форм не совпадает с каталогом");
    }
    for name in names {
        let length = usize::from(cursor.take(1)?[0]);
        if cursor.take(length)? != name.as_bytes() {
            return Err("Имя формы не совпадает с каталогом");
        }
    }
    let primitives = cursor.word()? as usize;
    if primitives > 4096 {
        return Err("Слишком много примитивов форм");
    }
    let mut out = Vec::with_capacity(primitives);
    for _ in 0..primitives {
        let vertex_count = cursor.word()? as usize;
        let mut shapes = Vec::with_capacity(count);
        for _ in 0..count {
            let entries = cursor.word()? as usize;
            if entries > vertex_count {
                return Err("Лишние смещения формы");
            }
            let mut list = Vec::with_capacity(entries);
            for _ in 0..entries {
                let index = cursor.word()?;
                if index as usize >= vertex_count {
                    return Err("Индекс формы вне меша");
                }
                list.push((
                    index,
                    Vec3::new(cursor.float()?, cursor.float()?, cursor.float()?),
                ));
            }
            shapes.push(list);
        }
        out.push(PrimitiveShapes {
            vertex_count,
            shapes,
        });
    }
    if cursor.at != bytes.len() {
        return Err("Хвост в файле форм");
    }
    Ok(out)
}

struct PreparedSkin {
    definition: Skin,
    shapes: Vec<PrimitiveShapes>,
}

struct LoadedSkin {
    id: SkinId,
    source: VerifiedSkinSource,
    scene: SkinScene,
}

impl PreparedSkin {
    fn load(self, server: &AssetServer) -> LoadedSkin {
        let Skin {
            id,
            model,
            sha256,
            height,
            wardrobe,
            ..
        } = self.definition;
        LoadedSkin {
            id,
            source: VerifiedSkinSource {
                model_path: model.clone(),
                sha256,
            },
            scene: SkinScene {
                // IK adjusts joints after dynamic skinned bounds have been computed.
                scene: server
                    .load_builder()
                    .with_settings(|settings: &mut bevy::gltf::GltfLoaderSettings| {
                        settings.skinned_mesh_bounds_policy =
                            Some(bevy::gltf::GltfSkinnedMeshBoundsPolicy::NoFrustumCulling);
                    })
                    .load(GltfAssetLabel::Scene(0).from_asset(model)),
                height,
                wardrobe,
                shapes: self.shapes,
            },
        }
    }
}

impl LoadedSkin {
    fn install(self, assets: &mut CharacterAssets) {
        assets.skin_sources.insert(self.id, self.source);
        assets.skins.insert(self.id, self.scene);
    }
}

fn validate_shapes_path(path: &str) -> Result<(), &'static str> {
    if !path.is_empty()
        && (!path.starts_with("characters/skins/")
            || !path.ends_with(".shapes")
            || path.contains(".."))
    {
        return Err("Неверный путь файла форм");
    }
    Ok(())
}

fn prepare_skin(skin: Skin) -> Result<PreparedSkin, Box<dyn std::error::Error>> {
    verify(&skin.model, &skin.sha256)?;
    skin.wardrobe.validate()?;
    let appearance = &skin.wardrobe.appearance;
    validate_shapes_path(&appearance.file)?;
    let shapes = if appearance.file.is_empty() {
        Vec::new()
    } else {
        let bytes = read(
            &Path::new("assets").join(&appearance.file),
            64 * 1024 * 1024,
        )?;
        if format!("{:x}", Sha256::digest(&bytes)) != appearance.sha256 {
            return Err("Файл форм не прошёл проверку SHA-256".into());
        }
        parse_shapes(&bytes, &appearance.targets)?
    };
    Ok(PreparedSkin {
        definition: skin,
        shapes,
    })
}

fn validate_model_reference(
    relative: &str,
    expected: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if !relative.starts_with("characters/")
        || !relative.ends_with(".glb")
        || relative.contains([':', '\\'])
        || relative
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
        || expected.len() != 64
        || !expected.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Неверный путь/хеш персонажа".into());
    }
    Ok(())
}

pub(super) fn verify(relative: &str, expected: &str) -> Result<(), Box<dyn std::error::Error>> {
    validate_model_reference(relative, expected)?;
    let bytes = read(&Path::new("assets").join(relative), 128 * 1024 * 1024)?;
    if !bytes.starts_with(b"glTF") || format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err("Подготовленный GLB не прошёл проверку SHA-256".into());
    }
    Ok(())
}

pub(super) fn load(
    server: Option<Res<AssetServer>>,
    policy: Option<Res<LibraryPolicy>>,
    mut assets: ResMut<CharacterAssets>,
    mut demand: ResMut<demand::Demand>,
    policy_mode: Option<Res<SnapshotSkinDemand>>,
) {
    let Some(server) = server else {
        return;
    };
    assets.snapshot_skin_demand = policy_mode.is_some();
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let catalog: Catalog = serde_json::from_slice(&read(
            Path::new("assets/characters/catalog.json"),
            1024 * 1024,
        )?)?;
        if catalog.version != 1
            || !catalog.height.is_finite()
            || !(1.5..=2.0).contains(&catalog.height)
            || !(6..=256).contains(&catalog.skins.len())
            || catalog.bones.len() != 65
            || !(1..=8).contains(&catalog.motions.len())
        {
            return Err("Неверный каталог персонажей".into());
        }
        let policy = policy.as_ref().ok_or("Не загружена политика анимаций")?;
        // Resolve duplicate names exactly once, in the same bank order as the graph.
        let mut canonical = BTreeMap::new();
        for motion in &catalog.motions {
            for name in &motion.clips {
                canonical
                    .entry(name.as_str())
                    .or_insert((motion.model.as_str(), motion.sha256.as_str()));
            }
        }
        policy.validate_catalog(
            canonical
                .iter()
                .map(|(&name, &(bank, hash))| (name, bank, hash)),
        )?;
        let mut ids = BTreeSet::new();
        for skin in catalog.skins {
            if !ids.insert(skin.id)
                || skin.name.is_empty()
                || skin.name.chars().count() > 64
                || !skin.height.is_finite()
                || (skin.height - catalog.height).abs() > 0.001
            {
                return Err("Некорректный скин в каталоге".into());
            }
            if assets.snapshot_skin_demand {
                validate_model_reference(&skin.model, &skin.sha256)?;
                skin.wardrobe.validate()?;
                validate_shapes_path(&skin.wardrobe.appearance.file)?;
                demand.defer(skin);
            } else {
                prepare_skin(skin)?.load(&server).install(&mut assets);
            }
        }
        for bone in &catalog.bones {
            if bone.name.is_empty()
                || bone.path.last() != Some(&bone.name)
                || bone.path.len() > 128
                || bone.parent.is_some_and(|parent| parent >= 65)
                || assets.targets.contains_key(&bone.name)
            {
                return Err("Неверный путь кости персонажа".into());
            }
            let path: Vec<_> = bone.path.iter().cloned().map(Name::new).collect();
            assets.targets.insert(
                bone.name.clone(),
                AnimationTargetId::from_names(path.iter()),
            );
        }
        assets.bones = catalog.bones;
        super::supplied::register(&mut assets);
        for motion in catalog.motions {
            if motion.clips.is_empty() {
                return Err("Пустой банк движений".into());
            }
            verify(&motion.model, &motion.sha256)?;
            assets.banks.push(server.load(motion.model));
        }
        assets.policies = policy
            .clips()
            .map(|clip| (clip.name.clone(), clip.playback))
            .collect();
        Ok(())
    })();
    if let Err(error) = result {
        warn!("Ресурсы персонажей: {error}");
        assets.failure = Some(error.to_string());
    }
}

pub(super) fn prepare_graph(
    server: Option<Res<AssetServer>>,
    gltfs: Option<Res<Assets<Gltf>>>,
    graphs: Option<ResMut<Assets<AnimationGraph>>>,
    mut assets: ResMut<CharacterAssets>,
    clips: Option<ResMut<Assets<AnimationClip>>>,
    definition: Option<Res<crate::animation::Definition>>,
    gltf_nodes: Option<Res<Assets<GltfNode>>>,
) {
    if assets.graph.is_some() || assets.failure.is_some() || assets.banks.is_empty() {
        return;
    }
    let (Some(server), Some(gltfs), Some(mut graphs)) = (server, gltfs, graphs) else {
        return;
    };
    let (Some(mut clips), Some(definition), Some(gltf_nodes)) = (clips, definition, gltf_nodes)
    else {
        return;
    };
    let mut handles = BTreeMap::new();
    for bank in &assets.banks {
        let Some(gltf) = gltfs.get(bank) else {
            if matches!(
                server.get_load_state(bank.id()),
                Some(bevy::asset::LoadState::Failed(_))
            ) {
                assets.failure = Some("Не удалось загрузить готовые движения".into());
            }
            return;
        };
        for (name, handle) in &gltf.named_animations {
            handles
                .entry(name.to_string())
                .or_insert_with(|| handle.clone());
        }
    }
    for binding in &definition.bindings {
        let expected = if binding.looped {
            PlaybackPolicy::Loop
        } else {
            PlaybackPolicy::OneShot
        };
        if !handles.contains_key(&binding.clip)
            || assets.clip_policy(&binding.clip) != Some(expected)
        {
            assets.failure = Some(format!(
                "Нет движения или неверна его политика {}",
                binding.clip
            ));
            return;
        }
    }
    if handles.len() != assets.policies.len()
        || handles
            .keys()
            .any(|name| !assets.policies.contains_key(name))
    {
        assets.failure = Some("Готовый граф не совпадает с политикой каталога".into());
        return;
    }
    let mut durations = BTreeMap::new();
    for (name, handle) in &handles {
        let Some(clip) = clips.get(handle) else {
            return;
        };
        if !clip.duration().is_finite()
            || clip.duration() < 0.0
            || (clip.duration() == 0.0 && assets.clip_policy(name) != Some(PlaybackPolicy::Pose))
        {
            assets.failure = Some(format!("Неверная длительность готового клипа {name}"));
            return;
        }
        durations.insert(name.clone(), clip.duration());
    }
    assets.durations = durations;
    let names: Vec<_> = handles.keys().cloned().collect();
    let (mut graph, nodes) = AnimationGraph::from_clips(handles.values().cloned());
    assets.clips = names.into_iter().zip(nodes).collect();
    let result = (|| -> Result<(), String> {
        let bank = assets
            .banks
            .first()
            .and_then(|handle| gltfs.get(handle))
            .ok_or("Нет базового банка")?;
        let node = |name: &str| {
            bank.named_nodes
                .get(name)
                .and_then(|handle| gltf_nodes.get(handle))
        };
        let armature = node("Armature").ok_or("Нет Armature")?.transform;
        let mut joints = Vec::with_capacity(assets.bones.len());
        for bone in &assets.bones {
            let target = *assets.targets.get(&bone.name).ok_or("Нет target кости")?;
            let layer = definition
                .layers
                .iter()
                .flat_map(|layer| {
                    layer.roots.iter().filter_map(|root| {
                        bone.path
                            .iter()
                            .position(|part| part == root)
                            .map(|depth| (depth, layer.layer))
                    })
                })
                .max_by_key(|(depth, _)| *depth)
                .map(|(_, layer)| layer)
                .ok_or("Кость не входит в слой")?;
            graph.add_target_to_mask_group(target, layer as u32);
            joints.push(RigJoint {
                name: bone.name.clone(),
                target,
                parent: bone.parent,
                bind: node(&bone.name).ok_or("Нет bind кости")?.transform,
            });
        }
        for layer in &definition.layers {
            for root in &layer.roots {
                if !assets.targets.contains_key(root) {
                    return Err(format!("Нет корня слоя {root}"));
                }
            }
        }
        let mut pose_library = LayerPoseLibrary::from_rig(&joints)?;
        assets.bind_pose = joints
            .iter()
            .map(|joint| (joint.target, joint.bind))
            .collect();
        assets.store_canonical_driver(&joints, armature);
        for (name, handle) in &handles {
            for layer in Layer::ALL {
                let index =
                    graph.add_clip_with_mask(handle.clone(), 15 ^ layer.bit(), 1.0, graph.root);
                assets.layer_clips.insert((name.clone(), layer), index);
                assets.node_sources.insert(
                    index,
                    CharacterNodeSource {
                        clip: name.clone(),
                        layer,
                        directional: None,
                        clip_handle: handle.clone(),
                    },
                );
                pose_library.sources.insert(
                    index,
                    PoseSource {
                        clip: handle.clone(),
                        layer,
                        reverse: false,
                    },
                );
            }
        }
        for binding in &definition.bindings {
            if binding.role.moving() {
                continue;
            }
            let handle = handles.get(&binding.clip).ok_or("Нет клипа роли")?;
            let nodes = Layer::ALL.map(|layer| {
                graph.add_clip_with_mask(handle.clone(), 15 ^ layer.bit(), 1.0, graph.root)
            });
            let duration = assets.durations[&binding.clip];
            for (layer, index) in Layer::ALL.into_iter().zip(nodes) {
                assets.node_sources.insert(
                    index,
                    CharacterNodeSource {
                        clip: binding.clip.clone(),
                        layer,
                        directional: None,
                        clip_handle: handle.clone(),
                    },
                );
                pose_library.sources.insert(
                    index,
                    PoseSource {
                        clip: handle.clone(),
                        layer,
                        reverse: false,
                    },
                );
            }
            assets.motions.insert(
                MotionKey::Stationary(binding.role),
                MotionClip {
                    nodes,
                    duration,
                    phase_offset: binding.phase_offset,
                    natural_speed: 0.0,
                    role: binding.role,
                },
            );
        }
        for direction in &definition.directions {
            let binding = definition
                .binding(direction.role)
                .ok_or("Нет привязки направления")?;
            let source = handles
                .get(&binding.clip)
                .and_then(|handle| clips.get(handle))
                .ok_or("Нет источника направления")?;
            let duration = source.duration();
            let delta = sector_yaw(direction.sector) - direction.source_motion_yaw_radians;
            let derived = directional::derive(source, &joints, armature, delta, direction.reverse)?;
            let handle = clips.add(derived);
            let nodes = Layer::ALL.map(|layer| {
                graph.add_clip_with_mask(handle.clone(), 15 ^ layer.bit(), 1.0, graph.root)
            });
            for (layer, index) in Layer::ALL.into_iter().zip(nodes) {
                assets.node_sources.insert(
                    index,
                    CharacterNodeSource {
                        clip: binding.clip.clone(),
                        layer,
                        directional: Some(DirectionalSource {
                            yaw_radians: delta,
                            reverse: direction.reverse,
                        }),
                        clip_handle: handle.clone(),
                    },
                );
                pose_library.sources.insert(
                    index,
                    PoseSource {
                        clip: handles[&binding.clip].clone(),
                        layer,
                        reverse: direction.reverse,
                    },
                );
            }
            assets.motions.insert(
                MotionKey::Directional {
                    gait: direction.gait,
                    sector: direction.sector,
                },
                MotionClip {
                    nodes,
                    duration,
                    phase_offset: motion_phase_offset(binding, direction),
                    natural_speed: binding.natural_speed_mps,
                    role: binding.role,
                },
            );
        }
        assets.pose_library = Some(pose_library);
        Ok(())
    })();
    if let Err(error) = result {
        assets.failure = Some(error);
        return;
    }
    assets.graph = Some(graphs.add(graph));
}

fn motion_phase_offset(
    binding: &crate::animation::Binding,
    direction: &crate::animation::DirectionalBinding,
) -> f32 {
    if direction.reverse {
        direction.reverse_phase_offset
    } else {
        binding.phase_offset
    }
}
