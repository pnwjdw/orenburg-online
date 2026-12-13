//! Local outfit editor for authored accessories, attached to live character bones.

mod motion;

mod wing;

use crate::replication::ClientWorld;
use bevy::{asset::LoadState, gltf::Gltf, prelude::*, world_serialization::WorldInstanceReady};
use dear_imgui_rs::{ListClipper, TreeNodeFlags, Ui};
use oren_characters::view::{
    CharacterVisual,
    accessories::{
        AccessoryInstance, AccessoryMeshPart, OriginalEditorMount, original_editor_mount,
    },
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Result<T = ()> = std::result::Result<T, String>;
const INDEX: &str = "characters/accessories/catalog.json";
const LIMIT: usize = 16 * 1024 * 1024;
const PREFIX: &str = "characters/accessories/supplied";

#[derive(Clone, Copy, Debug, Default, PartialOrd, Ord, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    Headwear,
    Face,
    Eyewear,
    Torso,
    Wrist,
    Hand,
    #[default]
    Unassigned,
}

impl Category {
    const ALL: [Self; 7] = [
        Self::Headwear,
        Self::Face,
        Self::Eyewear,
        Self::Torso,
        Self::Wrist,
        Self::Hand,
        Self::Unassigned,
    ];
    const LABELS: [&str; 7] = [
        "Головные уборы",
        "Маски",
        "Очки",
        "Одежда и рюкзаки",
        "Часы",
        "Предметы в руке",
        "Прочие аксессуары",
    ];
    fn bone(self) -> Option<usize> {
        match self {
            Self::Torso => Some(1),
            Self::Wrist => Some(2),
            Self::Hand => Some(5),
            Self::Headwear | Self::Face | Self::Eyewear => Some(0),
            Self::Unassigned => None,
        }
    }
}

const BONES: [(&str, &[&str]); 6] = [
    ("Голова", &["Head", "-Head"]),
    ("Грудь", &["spine_03", "Spine2", "-Spine1"]),
    ("Левое запястье", &["lowerarm_l", "-L-ForeArm"]),
    ("Правое запястье", &["lowerarm_r", "-R-ForeArm"]),
    ("Левая кисть", &["hand_l", "-L-Hand"]),
    ("Правая кисть", &["hand_r", "-R-Hand"]),
];

const ATTACHMENT_LABELS: [&str; 7] = [
    "Без крепления",
    BONES[0].0,
    BONES[1].0,
    BONES[2].0,
    BONES[3].0,
    BONES[4].0,
    BONES[5].0,
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    version: u16,
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    asset: String,
    sha256: String,
    bytes: usize,
    triangles: usize,
    bounds: [[f32; 3]; 2],
    anchor: Category,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedMount {
    sha256: String,
    category: Category,
}

fn reviewed_mounts() -> Result<BTreeMap<String, ReviewedMount>> {
    ron::from_str(include_str!("../../../data/supplied-accessory-mounts.ron"))
        .map_err(|error| format!("Точки крепления аксессуаров: {error}"))
}

#[derive(Clone)]
struct Pose {
    bone: Option<usize>,
    position: [f32; 3],
    rotation: [f32; 3],
    scale: f32,
}

impl Pose {
    fn at(category: Category) -> Self {
        Self {
            bone: category.bone(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
        }
    }
    fn transform(
        &self,
        frame: Quat,
        item: &Item,
        measured: Option<OriginalEditorMount>,
    ) -> Transform {
        let [yaw, pitch, roll] = self.rotation.map(f32::to_radians);
        let mut translation = Vec3::from_array(self.position);
        let edit = Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
        if let Some(measured) = measured {
            let (measured, scale_offset) = match measured {
                OriginalEditorMount::Crown(pose) => (pose, item.bounds[0][1] * (1.0 - self.scale)),
                OriginalEditorMount::Wings { pose, .. } => (pose, 0.0),
            };
            return Transform::from_translation(
                measured.translation
                    + frame * translation
                    + measured.rotation * Vec3::Y * scale_offset,
            )
            .with_rotation((frame * edit * frame.inverse() * measured.rotation).normalize())
            .with_scale(Vec3::splat(self.scale));
        }
        if item.anchor == Category::Headwear && self.bone == Category::Headwear.bone() {
            // Keep the lower edge in contact as the author adjusts scale.
            translation.y += 0.14 - item.bounds[0][1] * self.scale;
        }
        Transform::from_translation(frame * translation)
            .with_rotation(frame * edit)
            .with_scale(Vec3::splat(self.scale))
    }
}

struct Choice {
    item: usize,
    pose: Pose,
    failed: bool,
}

impl Choice {
    fn set_bone(&mut self, bone: Option<usize>) {
        if self.pose.bone != bone {
            self.pose.bone = bone;
            self.failed = false;
        }
    }
}

struct Preview {
    item: usize,
    root: Entity,
    asset: Handle<Gltf>,
    started: Instant,
    target: Entity,
    frame: Quat,
}

impl Preview {
    fn pose(
        &mut self,
        world: &World,
        owner: Entity,
        target: Entity,
        choice: &Choice,
        item: &Item,
    ) -> Result<(Transform, Option<f32>)> {
        if self.target != target {
            self.frame = attachment_frame(world, owner, target)?;
            self.target = target;
        }
        let measured = world
            .get::<AccessoryInstance>(self.root)
            .and_then(|instance| {
                original_editor_mount(world, instance.model, target, &item.id, &item.sha256)
            });
        let forward_limit = match measured {
            Some(OriginalEditorMount::Wings { forward_limit, .. }) => Some(forward_limit),
            _ => None,
        };
        Ok((
            choice.pose.transform(self.frame, item, measured),
            forward_limit,
        ))
    }
}
#[derive(Default)]
struct Displayed {
    current: Option<Preview>,
    next: Option<Preview>,
}

#[derive(Component)]
struct LoadingAttachment;

#[derive(Component)]
struct ReadyAttachment;

#[derive(Resource)]
pub(crate) struct Accessories {
    assets: PathBuf,
    entries: Vec<Item>,
    mounts: BTreeMap<String, ReviewedMount>,
    category: usize,
    query: String,
    choices: BTreeMap<Category, Choice>,
    visible: BTreeMap<Category, Displayed>,
    model: Option<Entity>,
    error: Option<String>,
}

fn read(root: &Path, relative: &str, maximum: usize) -> Result<Vec<u8>> {
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("Файл аксессуара вышел за пределы каталога".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > maximum {
        return Err("Файл аксессуара превышает допустимый размер".into());
    }
    Ok(bytes)
}

impl Accessories {
    fn load(root: &Path) -> Result<Self> {
        let assets = root
            .join("assets")
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if !assets.starts_with(root) {
            return Err("Каталог аксессуаров находится вне игры".into());
        }
        let mut index: Index = serde_json::from_slice(&read(&assets, INDEX, 2 * 1024 * 1024)?)
            .map_err(|e| e.to_string())?;
        let mut ids = BTreeSet::new();
        if index.version != 1
            || index.items.is_empty()
            || index.items.len() > 2_048
            || index.items.iter().any(|item| {
                item.id.is_empty()
                    || item.id.len() > 64
                    || !item
                        .id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                    || !ids.insert(&item.id)
                    || item.asset != format!("{PREFIX}/{}-{}.glb", item.id, item.sha256)
                    || item.sha256.len() != 64
                    || !item.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
                    || !(20..=LIMIT).contains(&item.bytes)
                    || item.triangles == 0
                    || item.bounds.iter().flatten().any(|value| !value.is_finite())
            })
        {
            return Err("Неверный каталог исходных аксессуаров".into());
        }
        index.items.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self {
            assets,
            entries: index.items,
            mounts: reviewed_mounts()?,
            category: 0,
            query: String::new(),
            choices: BTreeMap::new(),
            visible: BTreeMap::new(),
            model: None,
            error: None,
        })
    }

    fn item_category(&self, item: &Item) -> Category {
        self.mounts
            .get(&item.id)
            .filter(|mount| item.anchor == Category::Unassigned && mount.sha256 == item.sha256)
            .map_or(item.anchor, |mount| mount.category)
    }

    fn select(&mut self, item: usize) {
        let category = self.item_category(&self.entries[item]);
        if let Some(current) = self.choices.get_mut(&category)
            && current.item == item
        {
            current.failed = false;
        } else {
            self.choices.insert(
                category,
                Choice {
                    item,
                    pose: Pose::at(category),
                    failed: false,
                },
            );
        }
        self.error = None;
    }

    pub(crate) fn draw(&mut self, ui: &Ui) {
        if !ui.collapsing_header("Каталог аксессуаров", TreeNodeFlags::empty()) {
            return;
        }
        ui.combo_simple_string("Категория", &mut self.category, &Category::LABELS);
        let category = Category::ALL[self.category];
        let current = self
            .choices
            .get(&category)
            .map_or("Нет", |choice| self.entries[choice.item].id.as_str());
        let mut selected = None;
        if let Some(_popup) = ui.begin_combo("Аксессуар", current) {
            ui.input_text("Поиск аксессуара", &mut self.query).build();
            let query = self.query.trim().to_ascii_lowercase();
            let choices = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    self.item_category(item) == category && item.id.contains(&query)
                })
                .collect::<Vec<_>>();
            if choices.is_empty() {
                ui.text_disabled("Аксессуары не найдены");
            }
            for row in ListClipper::new(choices.len()).begin(ui).iter() {
                let (index, item) = choices[row];
                if ui
                    .selectable_config(&item.id)
                    .selected(item.id == current)
                    .build()
                {
                    selected = Some(index);
                }
            }
        }
        if let Some(item) = selected {
            self.select(item);
        }
        if let Some(choice) = self.choices.get_mut(&category) {
            let mut active_bone = choice.pose.bone.map_or(0, |index| index + 1);
            if ui.combo_simple_string("Крепление", &mut active_bone, &ATTACHMENT_LABELS) {
                choice.set_bone(active_bone.checked_sub(1));
                self.error = None;
            }
            if choice.pose.bone.is_none() {
                ui.text_disabled("Выберите точку крепления");
            }
            if ui.button("Исходная посадка") {
                choice.pose = Pose::at(category);
                choice.failed = false;
                self.error = None;
            }
            ui.same_line();
            if ui.button("Снять аксессуар") {
                self.choices.remove(&category);
                self.error = None;
                return;
            }
            for (label, value) in ["Вбок", "Вверх", "Вперёд"]
                .into_iter()
                .zip(&mut choice.pose.position)
            {
                ui.slider_f32(label, value, -0.45, 0.45);
            }
            for (label, value) in ["Поворот", "Наклон", "Крен"]
                .into_iter()
                .zip(&mut choice.pose.rotation)
            {
                ui.slider_f32(label, value, -180.0, 180.0);
            }
            ui.slider_f32("Масштаб", &mut choice.pose.scale, 0.2, 3.0);
        }
        if let Some(error) = &self.error {
            ui.text_wrapped(error);
        }
    }
}

fn bone(world: &World, model: Entity, anchor: usize) -> Option<Entity> {
    let mut pending = vec![model];
    let names = BONES.get(anchor)?.1;
    for _ in 0..4_096 {
        let entity = pending.pop()?;
        if world.get::<Name>(entity).is_some_and(|name| {
            names
                .iter()
                .any(|expected| name.as_str().eq_ignore_ascii_case(expected))
        }) {
            return Some(entity);
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter());
        }
    }
    None
}

fn remove(world: &mut World, preview: Option<Preview>) {
    if let Some(preview) = preview
        && let Ok(root) = world.get_entity_mut(preview.root)
    {
        root.despawn();
    }
}

fn editor_basis(body: Quat, joint: Quat) -> Quat {
    // Source attachments are authored with +Z forward. The body uses -Z.
    (joint.inverse() * body * Quat::from_rotation_y(std::f32::consts::PI)).normalize()
}

fn attachment_frame(world: &World, owner: Entity, target: Entity) -> Result<Quat> {
    let rotation = |entity| {
        world
            .get::<GlobalTransform>(entity)
            .map(GlobalTransform::rotation)
            .filter(|rotation| {
                rotation.is_finite() && (rotation.length_squared() - 1.0).abs() < 0.001
            })
            .ok_or_else(|| "Точка крепления не имеет готовой ориентации".to_owned())
    };
    Ok(editor_basis(rotation(owner)?, rotation(target)?))
}

fn request(
    world: &mut World,
    catalog: &Path,
    item: &Item,
    choice: &Choice,
    owner: AccessoryInstance,
    target: Entity,
) -> Result<Preview> {
    verify_item(catalog, item)?;
    let frame = attachment_frame(world, owner.owner, target)?;
    let asset = world.resource::<AssetServer>().load(item.asset.clone());
    let measured = original_editor_mount(world, owner.model, target, &item.id, &item.sha256);
    let pose = choice.pose.transform(frame, item, measured);
    let root = world
        .spawn((
            owner,
            LoadingAttachment,
            ChildOf(target),
            Visibility::Hidden,
            pose,
        ))
        .id();
    Ok(Preview {
        item: choice.item,
        root,
        asset,
        started: Instant::now(),
        target,
        frame,
    })
}

fn verify_item(catalog: &Path, item: &Item) -> Result {
    let bytes = read(catalog, &item.asset, LIMIT)?;
    if bytes.len() != item.bytes || format!("{:x}", Sha256::digest(&bytes)) != item.sha256 {
        return Err("Модель аксессуара не прошла проверку SHA-256".into());
    }
    Ok(())
}

fn update_preview(
    world: &mut World,
    display: &mut Displayed,
    choice: &Choice,
    item: &Item,
    owner: Entity,
    target: Entity,
) -> Result {
    if let Some(current) = &mut display.current
        && current.item == choice.item
    {
        let (pose, forward_limit) = current.pose(world, owner, target, choice, item)?;
        world
            .entity_mut(current.root)
            .insert((ChildOf(target), pose));
        wing::set_limit(world, current.root, forward_limit);
    }
    let Some(next) = &mut display.next else {
        return Ok(());
    };
    if matches!(
        world.resource::<AssetServer>().get_load_state(&next.asset),
        Some(LoadState::Failed(_))
    ) || next.started.elapsed() > Duration::from_secs(30)
    {
        return Err("Аксессуар не загрузился".into());
    }
    if world.get::<ReadyAttachment>(next.root).is_some() {
        let (pose, forward_limit) = next.pose(world, owner, target, choice, item)?;
        if !motion::start(world, next.root, &next.asset, item)? {
            return Ok(());
        }
        world
            .entity_mut(next.root)
            .insert((ChildOf(target), pose, Visibility::Inherited))
            .remove::<LoadingAttachment>();
        wing::set_limit(world, next.root, forward_limit);
        remove(world, display.current.take());
        display.current = display.next.take();
    } else if world.get::<WorldAssetRoot>(next.root).is_none()
        && let Some(asset) = world.resource::<Assets<Gltf>>().get(&next.asset)
    {
        let scene = asset
            .scenes
            .first()
            .ok_or("У аксессуара нет исходной сцены")?
            .clone();
        world.entity_mut(next.root).insert(WorldAssetRoot(scene));
    }
    Ok(())
}

fn sync(world: &mut World) {
    world.resource_scope(|world, mut catalog: Mut<Accessories>| {
        let local = world
            .resource::<ClientWorld>()
            .identity
            .as_ref()
            .map(|identity| identity.entity);
        let visible = world
            .query::<(Entity, &CharacterVisual)>()
            .iter(world)
            .find_map(|(owner, visual)| {
                (Some(visual.id()) == local).then_some((owner, visual.active_model()?))
            });
        if catalog.model != visible.map(|(_, model)| model) {
            for (_, display) in std::mem::take(&mut catalog.visible) {
                remove(world, display.current);
                remove(world, display.next);
            }
            catalog.model = visible.map(|(_, model)| model);
            for choice in catalog.choices.values_mut() {
                choice.failed = false;
            }
        }
        let Some((owner, model)) = visible else {
            return;
        };
        let catalog = &mut *catalog;
        for category in Category::ALL {
            let bound = catalog.choices.get_mut(&category).and_then(|choice| {
                let anchor = choice.pose.bone?;
                Some((choice, anchor))
            });
            let Some((choice, anchor)) = bound else {
                if let Some(display) = catalog.visible.remove(&category) {
                    remove(world, display.current);
                    remove(world, display.next);
                }
                continue;
            };
            if choice.failed {
                continue;
            }
            let display = catalog.visible.entry(category).or_default();
            if display
                .next
                .as_ref()
                .is_some_and(|preview| preview.item != choice.item)
            {
                remove(world, display.next.take());
            }
            let result = (|| {
                let target =
                    bone(world, model, anchor).ok_or("У скина нет выбранной точки крепления")?;
                if display.next.is_none()
                    && display
                        .current
                        .as_ref()
                        .is_none_or(|preview| preview.item != choice.item)
                {
                    display.next = Some(request(
                        world,
                        &catalog.assets,
                        &catalog.entries[choice.item],
                        choice,
                        AccessoryInstance { owner, model },
                        target,
                    )?);
                }
                update_preview(
                    world,
                    display,
                    choice,
                    &catalog.entries[choice.item],
                    owner,
                    target,
                )
            })();
            if let Err(error) = result {
                remove(world, display.next.take());
                choice.failed = true;
                catalog.error = Some(error);
            }
        }
    });
}

fn ready(
    event: On<WorldInstanceReady>,
    loading: Query<(), With<LoadingAttachment>>,
    children: Query<&Children>,
    meshes: Query<(), With<Mesh3d>>,
    mut commands: Commands,
) {
    if !loading.contains(event.entity) {
        return;
    }
    for child in children
        .iter_descendants(event.entity)
        .filter(|entity| meshes.contains(*entity))
    {
        commands.entity(child).insert(AccessoryMeshPart);
    }
    commands.entity(event.entity).insert(ReadyAttachment);
}

pub(crate) fn install(app: &mut App, root: &Path) {
    if root.join("assets").join(INDEX).is_file() {
        match Accessories::load(root) {
            Ok(catalog) => {
                app.insert_resource(catalog)
                    .add_observer(ready)
                    .add_systems(Update, sync);
                wing::install(app);
            }
            Err(error) => warn!("Каталог аксессуаров: {error}"),
        }
    }
}
