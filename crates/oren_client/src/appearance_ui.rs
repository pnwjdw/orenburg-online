//! Character editor (Shift+F7): outfit, colours, figure and face of the local
//! character. The same `Outfit`/`Appearance` components will later be driven by
//! shops, the barber and the gym; here they are edited directly.

use crate::replication::ClientWorld;
use bevy::prelude::*;
use dear_imgui_rs::{Condition, TreeNodeFlags, Ui};
use oren_characters::view::{
    Appearance, CharacterAssets, CharacterVisual, Outfit, WardrobeItem, Worn,
    accessories::wristwatch::reconcile::{
        WristwatchReconciliation, WristwatchStatus, wristwatch_item,
    },
    accessories::{SHUTTER_FRAME_ID, ShutterFrameSource, shutter_item},
};
use oren_shared::skins::SkinId;

const SLOTS: [(&str, &str); 8] = [
    ("top", "Верх"),
    ("legs", "Низ"),
    ("shoes", "Обувь"),
    ("hat", "Головной убор"),
    ("hair", "Причёска"),
    ("beard", "Борода"),
    ("eyewear", "Очки"),
    ("watch", "Часы"),
];

/// Russian label of an appearance shape.
fn shape_label(name: &str) -> &str {
    match name {
        "muscle" => "Мускулатура",
        "fat" => "Полнота",
        "belly" => "Живот",
        "chest" => "Грудь",
        "nose_length" => "Длина носа",
        "nose_width" => "Ширина носа",
        "mouth_width" => "Ширина рта",
        "lips" => "Губы",
        "eye_size" => "Размер глаз",
        "eye_spacing" => "Расстояние между глазами",
        "brow_height" => "Высота бровей",
        "brow_arch" => "Изгиб бровей",
        "jaw_width" => "Челюсть",
        "cheeks" => "Скулы",
        "chin" => "Подбородок",
        "face_width" => "Ширина лица",
        other => other,
    }
}

/// Russian name of a wardrobe item id (`top/tshirt-oversize` → `Футболка оверсайз`).
fn item_label(id: &str) -> String {
    let name = id.split_once('/').map_or(id, |(_, rest)| rest);
    let (style, fit) = name.split_once('-').map_or((name, ""), |(s, f)| (s, f));
    let base = match (id.split('/').next().unwrap_or(""), style) {
        (_, "tshirt") => "Футболка",
        (_, "longsleeve") => "Лонгслив",
        (_, "hoodie") => "Худи",
        (_, "jacket") => "Куртка",
        (_, "jeans") => "Джинсы",
        (_, "trousers") => "Брюки",
        (_, "sneakers") => "Кроссовки",
        (_, "boots") => "Ботинки",
        (_, "hightops") => "Высокие кеды",
        (_, "slipons") => "Слипоны",
        ("hair", "simple") => "Пробор",
        ("hair", "buzzed") => "Короткая стрижка",
        ("hair", "long") => "Длинные волосы",
        ("hair", "buns") => "Два пучка",
        ("beard", "full") => "Полная борода",
        ("beard", "mustache") => "Усы",
        ("beard", "goatee") => "Эспаньолка",
        ("hat", "beanie") => "Вязаная шапка",
        ("eyewear", "round") => return "Круглая оправа".into(),
        ("eyewear", "shutter") => return "Зелёные очки-жалюзи".into(),
        ("watch", "metal") => return "Часы с металлическим браслетом".into(),
        _ => return name.to_owned(),
    };
    match fit {
        "oversize" => format!("{base} оверсайз"),
        "slim" => format!("{base} узкие/приталенные"),
        "wide" => format!("{base} широкие"),
        "" | "parted" | "female" => base.to_owned(),
        other => format!("{base} {other}"),
    }
}

/// Body shapes come first in the catalog; the rest are face shapes.
const BODY_SHAPES: usize = 4;

/// Editor state for the local character.
#[derive(Resource, Default)]
pub(crate) struct AppearanceEditor {
    pub open: bool,
    skin: Option<SkinId>,
    has_wardrobe: bool,
    face_view: bool,
    face_angle: f32,
    body_angle: f32,
    items: Vec<WardrobeItem>,
    targets: Vec<String>,
    defaults: Vec<Worn>,
    outfit: Vec<Worn>,
    appearance: Appearance,
    changed: bool,
    watch_status: Option<WristwatchStatus>,
    /// Look waiting to be sent to the server (throttled while sliders move).
    pending: Option<oren_shared::CharacterLook>,
}

#[derive(Clone, Copy)]
pub(crate) enum InspectionView {
    Body(f32),
    Face(f32),
}

const BODY_VIEW_OBLIQUE_DEGREES: f32 = 32.0;

#[derive(Component)]
pub(crate) struct AppearanceFill;

fn light_inspection(
    editor: Res<AppearanceEditor>,
    mut commands: Commands,
    cameras: Query<Entity, With<crate::arena_view::FollowCamera>>,
    mut lights: Query<(Entity, &mut SpotLight), With<AppearanceFill>>,
) {
    let target = editor.inspection_view().zip(cameras.single().ok());
    let Some((view, camera)) = target else {
        for (entity, _) in &mut lights {
            commands.entity(entity).despawn();
        }
        return;
    };
    let (intensity, range) = match view {
        InspectionView::Face(_) => (5_500.0, 2.4),
        InspectionView::Body(_) => (36_000.0, 5.0),
    };
    if let Ok((_, mut light)) = lights.single_mut() {
        if light.intensity != intensity {
            light.intensity = intensity;
            light.range = range;
        }
        return;
    }
    commands.spawn((
        AppearanceFill,
        SpotLight {
            intensity,
            range,
            radius: 0.2,
            inner_angle: 0.42,
            outer_angle: 0.60,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(-0.12, 0.10, 0.18),
        ChildOf(camera),
    ));
}

impl AppearanceEditor {
    pub(crate) fn showing(&self) -> bool {
        self.open && self.skin.is_some()
    }

    pub(crate) fn inspection_view(&self) -> Option<InspectionView> {
        (self.showing() && (self.face_view || !self.has_wardrobe)).then(|| {
            if self.face_view {
                InspectionView::Face(self.face_angle.to_radians())
            } else {
                InspectionView::Body((self.body_angle + BODY_VIEW_OBLIQUE_DEGREES).to_radians())
            }
        })
    }

    fn slot_items(&self, slot: &str) -> Vec<&WardrobeItem> {
        self.items.iter().filter(|item| item.slot == slot).collect()
    }

    fn shape(&mut self, name: &str) -> &mut f32 {
        if let Some(index) = self.appearance.shape.iter().position(|(n, _)| n == name) {
            return &mut self.appearance.shape[index].1;
        }
        self.appearance.shape.push((name.to_owned(), 0.0));
        let last = self.appearance.shape.len() - 1;
        &mut self.appearance.shape[last].1
    }

    pub(crate) fn draw(
        &mut self,
        ui: &Ui,
        accessories: Option<&mut crate::supplied_accessories::Accessories>,
    ) {
        if !self.open || self.skin.is_none() {
            return;
        }
        let mut open = self.open;
        let height = if self.has_wardrobe { 620.0 } else { 235.0 };
        ui.window("Внешность###appearance")
            .opened(&mut open)
            .size([380.0, height], Condition::FirstUseEver)
            .position([20.0, 320.0], Condition::FirstUseEver)
            .build(|| {
                ui.checkbox("Крупный план", &mut self.face_view);
                if self.face_view {
                    ui.slider_f32("Ракурс лица", &mut self.face_angle, -75.0, 75.0);
                } else if !self.has_wardrobe {
                    ui.slider_f32("Ракурс", &mut self.body_angle, -180.0, 180.0);
                }
                if let Some(accessories) = accessories {
                    accessories.draw(ui);
                }
                let items_label = if self.has_wardrobe {
                    "Одежда и причёска"
                } else {
                    "Аксессуары"
                };
                if ui.collapsing_header(items_label, TreeNodeFlags::DEFAULT_OPEN) {
                    for (slot, label) in SLOTS {
                        let items = self.slot_items(slot);
                        if !self.has_wardrobe && items.is_empty() {
                            continue;
                        }
                        let mut names: Vec<String> = vec!["нет".into()];
                        names.extend(items.iter().map(|item| item_label(&item.id)));
                        let ids: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
                        let worn = self.outfit.iter().position(|w| {
                            ids.contains(&w.id)
                                || (!self.has_wardrobe
                                    && w.id.split_once('/').is_some_and(|(kind, _)| kind == slot))
                        });
                        let mut current = worn
                            .and_then(|i| ids.iter().position(|id| *id == self.outfit[i].id))
                            .map_or(0, |i| i + 1);
                        if ui.combo_simple_string(label, &mut current, &names) {
                            if let Some(index) = worn {
                                self.outfit.remove(index);
                            }
                            if current > 0 {
                                let id = ids[current - 1].clone();
                                let color = Some(if id == SHUTTER_FRAME_ID {
                                    [1.0; 3]
                                } else {
                                    self.defaults
                                        .iter()
                                        .find(|w| w.id.split('/').next() == id.split('/').next())
                                        .and_then(|w| w.color)
                                        .unwrap_or([0.5; 3])
                                });
                                self.outfit.push(Worn { id, color });
                            }
                            self.changed = true;
                        }
                        if matches!(slot, "top" | "legs" | "shoes" | "hat" | "eyewear" | "watch")
                            && let Some(index) =
                                self.outfit.iter().position(|w| ids.contains(&w.id))
                        {
                            let worn = &mut self.outfit[index];
                            let mut color = worn.color.unwrap_or(if worn.id == SHUTTER_FRAME_ID {
                                [1.0; 3]
                            } else {
                                [0.5; 3]
                            });
                            if ui.color_edit3(format!("Цвет: {label}"), &mut color) {
                                worn.color = Some(color);
                                self.changed = true;
                            }
                            if slot == "watch" {
                                match self.watch_status {
                                    Some(WristwatchStatus::CoveredByCuff) => {
                                        ui.text_disabled("Часы закрыты рукавом.")
                                    }
                                    Some(WristwatchStatus::Unavailable(_)) => ui.text_disabled(
                                        "На текущей форме руки часы не удалось подогнать.",
                                    ),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                if self.has_wardrobe && ui.collapsing_header("Цвета", TreeNodeFlags::DEFAULT_OPEN)
                {
                    let fallback_hair = self
                        .outfit
                        .iter()
                        .find(|w| w.id.starts_with("hair/"))
                        .and_then(|w| w.color)
                        .unwrap_or([0.2, 0.14, 0.1]);
                    for (label, field, fallback) in [
                        ("Волосы", 0, fallback_hair),
                        ("Борода", 1, fallback_hair),
                        ("Брови", 2, fallback_hair),
                        ("Глаза", 3, [0.35, 0.25, 0.15]),
                        ("Тон кожи", 4, [1.0, 1.0, 1.0]),
                    ] {
                        let slot = match field {
                            0 => &mut self.appearance.hair,
                            1 => &mut self.appearance.beard,
                            2 => &mut self.appearance.brows,
                            3 => &mut self.appearance.eyes,
                            _ => &mut self.appearance.skin,
                        };
                        let mut color = slot.unwrap_or(fallback);
                        if ui.color_edit3(label, &mut color) {
                            *slot = Some(color);
                            self.changed = true;
                        }
                    }
                }
                let targets = self.targets.clone();
                for (title, range) in [
                    ("Телосложение", 0..BODY_SHAPES.min(targets.len())),
                    ("Лицо", BODY_SHAPES.min(targets.len())..targets.len()),
                ] {
                    if self.has_wardrobe && ui.collapsing_header(title, TreeNodeFlags::DEFAULT_OPEN)
                    {
                        for name in &targets[range] {
                            let label = shape_label(name).to_owned();
                            let value = self.shape(name);
                            if ui.slider_f32(label, value, -1.0, 1.0) {
                                self.changed = true;
                            }
                        }
                    }
                }
                if ui.button("Сбросить") {
                    if self.has_wardrobe {
                        self.outfit = self.defaults.clone();
                        self.appearance = Appearance::default();
                    } else {
                        self.outfit.retain(|worn| !worn.id.starts_with("eyewear/"));
                    }
                    self.changed = true;
                }
            });
        self.open = open;
    }
}

pub(crate) fn toggle(
    mut input: ResMut<crate::client_input::InputRuntime>,
    world: Option<Res<ClientWorld>>,
    mut editor: ResMut<AppearanceEditor>,
) {
    let pressed = input.take_appearance_press();
    if world.as_deref().is_some_and(|world| world.free_camera) {
        editor.open = false;
    } else if !input.gallery_open && pressed {
        editor.open = !editor.open;
    }
}

/// Load the local character's wardrobe and push edits to its components.
fn sync(
    mut commands: Commands,
    mut editor: ResMut<AppearanceEditor>,
    world: Res<ClientWorld>,
    assets: Option<Res<CharacterAssets>>,
    watches: Option<Res<WristwatchReconciliation>>,
    shutter: (Option<Res<ShutterFrameSource>>, Option<Res<AssetServer>>),
    visuals: Query<(
        Entity,
        &CharacterVisual,
        Option<&Outfit>,
        Option<&Appearance>,
    )>,
) {
    let (Some(assets), Some(identity)) = (assets, world.identity.as_ref()) else {
        return;
    };
    let Some((entity, visual, outfit, appearance)) = visuals
        .iter()
        .find(|(_, visual, _, _)| visual.id() == identity.entity)
    else {
        return;
    };
    let Some(skin) = visual.visible_skin() else {
        return;
    };
    editor.watch_status = visual
        .active_model()
        .and_then(|model| watches.as_ref()?.status(model));
    if editor.skin != Some(skin) {
        let wardrobe = assets.wardrobe(skin);
        if wardrobe.is_none() && !assets.is_supplied_skin(skin) {
            editor.skin = None;
            return;
        }
        editor.skin = Some(skin);
        editor.has_wardrobe = wardrobe.is_some();
        if let Some(wardrobe) = wardrobe {
            editor.items = wardrobe.items.clone();
            editor
                .items
                .push(oren_characters::view::accessories::eyewear_item());
            editor.items.push(wristwatch_item());
            editor.targets = wardrobe.appearance.targets.clone();
            editor.defaults = wardrobe.outfit.clone();
        } else {
            editor.items.clear();
            editor.targets.clear();
            editor.defaults.clear();
        }
        editor.outfit = outfit.map_or_else(|| editor.defaults.clone(), |o| o.0.clone());
        editor.appearance = appearance.cloned().unwrap_or_default();
        editor.changed = false;
    }
    let shutter_fits =
        editor.has_wardrobe || oren_characters::view::accessories::supports_native_eyewear(skin);
    if shutter_fits
        && shutter
            .0
            .zip(shutter.1)
            .is_some_and(|(source, server)| source.ready(&server))
        && !editor.items.iter().any(|item| item.id == SHUTTER_FRAME_ID)
    {
        editor.items.push(shutter_item());
    }
    if editor.changed {
        editor.changed = false;
        let outfit = Outfit(editor.outfit.clone());
        let appearance = editor.appearance.clone();
        // Preview at once; the server keeps and saves it and echoes it to everyone.
        editor.pending = Some(oren_characters::view::to_look(&outfit, &appearance));
        commands.entity(entity).insert((outfit, appearance));
    }
}

/// Send the edited look to the server, at most four times a second.
fn send(
    time: Res<Time>,
    mut editor: ResMut<AppearanceEditor>,
    mut bridge: NonSendMut<crate::bridge::EmbeddedBridge>,
    mut wait: Local<f32>,
) {
    *wait -= time.delta_secs();
    if *wait > 0.0 {
        return;
    }
    if let Some(look) = editor.pending.take() {
        if let Err(error) = bridge.send(&oren_shared::ClientMessage::SetLook(look)) {
            warn!("Внешность не отправлена: {error}");
        }
        *wait = 0.25;
    }
}

pub(crate) struct AppearanceEditorPlugin;

impl Plugin for AppearanceEditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AppearanceEditor>()
            .add_systems(Update, (toggle, sync, send, light_inspection).chain());
    }
}
