//! Worn items and appearance. Every skin model carries its whole wardrobe as
//! named primitives (`Item:<id>[#part][@segment]`) over a complete body split
//! into segments (`Body:<segment>`), plus `Brows`, `Eyes` and `Eyes:iris`.
//! Equipped items are shown, the rest hidden, and a body segment is hidden only
//! while an equipped item fully covers it — taking off a shirt or shoes always
//! reveals a complete body with real toes. Colours (garments, hair, beard,
//! brows, irises, skin tone) and the body/face shape are chosen per character;
//! materials are copied per model instance so characters never share a colour.

use super::{
    CharacterAssets,
    assets::{SkinWardrobe, Worn},
    models::ModelInstance,
};
use bevy::{
    gltf::GltfMaterialName,
    mesh::{Mesh, VertexAttributeValues},
    prelude::*,
};

/// Items a character wears; without it the skin's default outfit is worn.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct Outfit(pub Vec<Worn>);

/// Body, face and colouring of a character (barber, gym, character editor).
/// Shape values are in [-1, 1] by target name (`muscle`, `fat`, `belly`,
/// `chest`, `nose_length`, `nose_width`, `mouth_width`, `lips`, `eye_size`,
/// `eye_spacing`, `brow_height`, `brow_arch`, `jaw_width`, `cheeks`, `chin`,
/// `face_width`). Colours are sRGB; `skin` multiplies the skin texture.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct Appearance {
    /// Shape target weights by name.
    pub shape: Vec<(String, f32)>,
    /// Hair colour (also beard and brows unless they are set).
    pub hair: Option<[f32; 3]>,
    /// Beard and mustache colour.
    pub beard: Option<[f32; 3]>,
    /// Eyebrow colour.
    pub brows: Option<[f32; 3]>,
    /// Iris colour.
    pub eyes: Option<[f32; 3]>,
    /// Skin tone multiplier (1 = the skin texture as authored).
    pub skin: Option<[f32; 3]>,
}

fn to_byte(color: [f32; 3]) -> [u8; 3] {
    color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn from_byte(color: [u8; 3]) -> [f32; 3] {
    color.map(|c| f32::from(c) / 255.0)
}

/// Network/persistent form of a character's outfit and appearance.
pub fn to_look(outfit: &Outfit, appearance: &Appearance) -> oren_shared::CharacterLook {
    oren_shared::CharacterLook {
        outfit: outfit
            .0
            .iter()
            .map(|worn| oren_shared::LookItem {
                id: worn.id.clone(),
                color: worn.color.map(to_byte),
            })
            .collect(),
        shape: appearance
            .shape
            .iter()
            .filter(|(_, value)| value.abs() >= 0.005)
            .map(|(name, value)| (name.clone(), (value.clamp(-1.0, 1.0) * 100.0).round() as i8))
            .collect(),
        hair: appearance.hair.map(to_byte),
        beard: appearance.beard.map(to_byte),
        brows: appearance.brows.map(to_byte),
        eyes: appearance.eyes.map(to_byte),
        skin: appearance.skin.map(to_byte),
    }
}

/// Components for a look received from the server (empty outfit: skin default).
pub fn from_look(look: &oren_shared::CharacterLook) -> (Option<Outfit>, Appearance) {
    let outfit = (!look.outfit.is_empty()).then(|| {
        Outfit(
            look.outfit
                .iter()
                .map(|item| Worn {
                    id: item.id.clone(),
                    color: item.color.map(from_byte),
                })
                .collect(),
        )
    });
    let appearance = Appearance {
        shape: look
            .shape
            .iter()
            .map(|(name, value)| (name.clone(), f32::from(*value) / 100.0))
            .collect(),
        hair: look.hair.map(from_byte),
        beard: look.beard.map(from_byte),
        brows: look.brows.map(from_byte),
        eyes: look.eyes.map(from_byte),
        skin: look.skin.map(from_byte),
    };
    (outfit, appearance)
}

/// The server look last applied to a character.
#[derive(Component, Clone, Debug, PartialEq)]
pub(super) struct AppliedLook(oren_shared::CharacterLook);

/// Apply looks from authoritative snapshots whenever the server's look changes;
/// local previews (character editor before the echo) are left alone otherwise.
pub(super) fn apply_looks(
    mut commands: Commands,
    frame: Res<super::CharacterViewFrame>,
    visuals: Query<(Entity, &super::CharacterVisual, Option<&AppliedLook>)>,
) {
    for player in &frame.0 {
        let Some((entity, _, applied)) = visuals
            .iter()
            .find(|(_, visual, _)| visual.id() == player.identity.entity)
        else {
            continue;
        };
        if applied.is_some_and(|applied| applied.0 == player.look) {
            continue;
        }
        let (outfit, appearance) = from_look(&player.look);
        let mut target = commands.entity(entity);
        match outfit {
            Some(outfit) => {
                target.insert(outfit);
            }
            None => {
                target.remove::<Outfit>();
            }
        }
        target.insert((appearance, AppliedLook(player.look.clone())));
    }
}

/// What was last applied to a model's primitives.
#[derive(Component, Clone, Debug, PartialEq)]
pub(super) struct Dressed(Vec<Worn>, Option<Appearance>);

impl Dressed {
    pub(super) fn matches_appearance(&self, appearance: Option<&Appearance>) -> bool {
        self.1.as_ref() == appearance
    }

    pub(super) fn matches_outfit(&self, worn: &[Worn]) -> bool {
        self.0 == worn
    }
}

/// Marks a material copied for one model instance.
#[derive(Component)]
pub(super) struct OwnMaterial;

/// The authored mesh of a primitive and its index in the skin model, kept when
/// a shaped copy replaces it.
#[derive(Component, Clone)]
pub(super) struct BaseMesh {
    handle: Handle<Mesh>,
    primitive: usize,
}

/// GLB primitive index from a glTF mesh asset label (`Mesh0/Primitive12`).
fn primitive_index(handle: &Handle<Mesh>) -> Option<usize> {
    let path = handle.path()?;
    let label = path.label()?;
    label.rsplit_once("/Primitive")?.1.parse().ok()
}

/// Positions of a primitive with appearance weights applied.
pub fn shaped(
    positions: &[[f32; 3]],
    deltas: &super::assets::PrimitiveShapes,
    weights: &[f32],
) -> Option<Vec<[f32; 3]>> {
    if positions.len() != deltas.vertex_count {
        return None;
    }
    let mut out = positions.to_vec();
    for (shape, weight) in deltas.shapes.iter().zip(weights) {
        if weight.abs() < 1e-4 {
            continue;
        }
        for (index, delta) in shape {
            let position = &mut out[*index as usize];
            for (axis, value) in position.iter_mut().enumerate() {
                *value += delta[axis] * weight;
            }
        }
    }
    Some(out)
}

/// sRGB channel to linear.
fn linear(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear material factor that turns a texture painted in `neutral` grey into `color`.
pub fn linear_factor(color: [f32; 3], neutral: f32) -> [f32; 3] {
    color.map(|c| (linear(c) / linear(neutral)).min(4.0))
}

/// Outfit actually worn: known items only, at most one per slot (first wins).
pub fn effective_outfit(wardrobe: &SkinWardrobe, requested: Option<&Outfit>) -> Vec<Worn> {
    let Some(requested) = requested else {
        return wardrobe.outfit.clone();
    };
    let mut slots = Vec::new();
    let mut worn = Vec::new();
    for choice in &requested.0 {
        if let Some(item) = wardrobe.items.iter().find(|item| item.id == choice.id)
            && !slots.contains(&item.slot)
        {
            slots.push(item.slot.clone());
            worn.push(choice.clone());
        }
    }
    worn
}

fn item_id(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("Item:")?;
    rest.split(['#', '@']).next()
}

/// Whether a named model primitive is visible for an outfit (`None`: not a wardrobe part).
pub fn primitive_visible(name: &str, wardrobe: &SkinWardrobe, worn: &[Worn]) -> Option<bool> {
    let wearing = |id: &str| worn.iter().any(|item| item.id == id);
    let covered = || {
        wardrobe
            .items
            .iter()
            .any(|item| wearing(&item.id) && item.hides.iter().any(|segment| segment == name))
    };
    if let Some(id) = item_id(name) {
        // Inner layers hide where outer ones cover them.
        return Some(wearing(id) && !covered());
    }
    if name.starts_with("Body:") {
        return Some(!covered());
    }
    // The barefoot contact sole is read by terrain fitting, never drawn.
    if name.starts_with("Contact:") {
        return Some(false);
    }
    None
}

/// Linear base colour for a named primitive, if the outfit or appearance sets one.
fn tint(
    name: &str,
    wardrobe: &SkinWardrobe,
    worn: &[Worn],
    appearance: Option<&Appearance>,
) -> Option<[f32; 3]> {
    const HAIR: f32 = 0.5;
    const IRIS: f32 = 0.45;
    let hair = appearance.and_then(|a| a.hair);
    if let Some(id) = item_id(name) {
        let item = wardrobe.items.iter().find(|item| item.id == id)?;
        // Shoe soles, socks and treads keep their own material colour.
        if name.contains('#') && !name.contains("#upper") {
            return None;
        }
        let chosen = match item.slot.as_str() {
            "hair" => hair,
            "beard" => appearance.and_then(|a| a.beard).or(hair),
            _ => None,
        }
        .or_else(|| worn.iter().find(|w| w.id == id).and_then(|w| w.color))?;
        return Some(linear_factor(chosen, item.neutral));
    }
    match name {
        "Brows" => {
            let fallback = worn
                .iter()
                .find(|w| w.id.starts_with("hair/"))
                .and_then(|w| w.color);
            let chosen = appearance.and_then(|a| a.brows).or(hair).or(fallback)?;
            Some(linear_factor(chosen, HAIR))
        }
        "Eyes:iris" => Some(linear_factor(appearance?.eyes?, IRIS)),
        _ if name.starts_with("Body:") => appearance?.skin,
        _ => None,
    }
}

/// Apply outfits and appearance before models are revealed, and again whenever
/// either changes.
#[allow(clippy::too_many_arguments)]
pub(super) fn dress_models(
    mut commands: Commands,
    assets: Res<CharacterAssets>,
    owners: Query<(Option<&Outfit>, Option<&Appearance>)>,
    models: Query<(Entity, &ModelInstance, Option<&Dressed>)>,
    children: Query<&Children>,
    names: Query<&GltfMaterialName>,
    mut visibility: Query<&mut Visibility>,
    mut handles: Query<(&mut MeshMaterial3d<StandardMaterial>, Has<OwnMaterial>)>,
    mut materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut mesh_handles: Query<(&mut Mesh3d, Option<&BaseMesh>)>,
    mut meshes: Option<ResMut<Assets<Mesh>>>,
) {
    for (entity, model, dressed) in &models {
        let Some(wardrobe) = assets.wardrobe(model.skin) else {
            continue;
        };
        let (requested, appearance) = owners.get(model.owner).unwrap_or((None, None));
        let worn = effective_outfit(wardrobe, requested);
        if dressed.is_some_and(|dressed| dressed.0 == worn && dressed.1.as_ref() == appearance) {
            continue;
        }
        let mut found = false;
        for part in children.iter_descendants(entity) {
            // Appearance shape: baked into a per-character copy of the mesh.
            if let (Ok((mut mesh, base)), Some(meshes), Some(shapes)) = (
                mesh_handles.get_mut(part),
                meshes.as_mut(),
                assets.shapes(model.skin),
            ) {
                let base = base.cloned().or_else(|| {
                    let primitive = primitive_index(&mesh.0)?;
                    let base = BaseMesh {
                        handle: mesh.0.clone(),
                        primitive,
                    };
                    commands.entity(part).insert(base.clone());
                    Some(base)
                });
                if let Some(base) = base {
                    let weights: Vec<f32> = wardrobe
                        .appearance
                        .targets
                        .iter()
                        .map(|name| {
                            appearance
                                .and_then(|a| a.shape.iter().find(|(n, _)| n == name))
                                .map_or(0.0, |(_, v)| v.clamp(-1.0, 1.0))
                        })
                        .collect();
                    let deltas = shapes.get(base.primitive);
                    let affected = deltas.is_some_and(|deltas| {
                        deltas
                            .shapes
                            .iter()
                            .zip(&weights)
                            .any(|(list, weight)| !list.is_empty() && weight.abs() >= 1e-4)
                    });
                    if !affected {
                        if mesh.0 != base.handle {
                            mesh.0 = base.handle.clone();
                        }
                    } else if let Some(deltas) = deltas
                        && let Some(source) = meshes.get(&base.handle)
                        && let Some(VertexAttributeValues::Float32x3(positions)) =
                            source.attribute(Mesh::ATTRIBUTE_POSITION)
                        && let Some(moved) = shaped(positions, deltas, &weights)
                    {
                        let mut copy = source.clone();
                        copy.insert_attribute(Mesh::ATTRIBUTE_POSITION, moved);
                        mesh.0 = meshes.add(copy);
                    }
                }
            }
            let Ok(name) = names.get(part) else {
                continue;
            };
            found = true;
            if let Some(show) = primitive_visible(&name.0, wardrobe, &worn) {
                let wanted = if show {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                if let Ok(mut current) = visibility.get_mut(part) {
                    if *current != wanted {
                        *current = wanted;
                    }
                } else {
                    commands.entity(part).insert(wanted);
                }
            }
            let Some(color) = tint(&name.0, wardrobe, &worn, appearance) else {
                continue;
            };
            let (Some(materials), Ok((mut handle, owned))) =
                (materials.as_mut(), handles.get_mut(part))
            else {
                continue;
            };
            if !owned {
                let Some(copy) = materials.get(&handle.0).cloned() else {
                    continue;
                };
                handle.0 = materials.add(copy);
                commands.entity(part).insert(OwnMaterial);
            }
            if let Some(mut material) = materials.get_mut(&handle.0) {
                let alpha = material.base_color.alpha();
                material.base_color = Color::linear_rgba(color[0], color[1], color[2], alpha);
            }
        }
        // The scene instance may not be spawned yet; retry until its parts exist.
        if found {
            commands
                .entity(entity)
                .insert(Dressed(worn, appearance.cloned()));
        }
    }
}
