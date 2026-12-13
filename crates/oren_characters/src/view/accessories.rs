//! Detachable eyewear fitted to the character in the prepared bind pose.
//!
//! Fit is measured from the model's CURRENT shaped bind-position meshes after
//! wardrobe dressing, not from another game's asset or a generic head size.
//! Vertices are transformed once by the actual Head inverse bind matrix and
//! attached below that bone, so animation/owner transforms are inherited once.
//! Integration must rebuild on model/Appearance changes, before revealing the
//! replacement model. Ordinary animation does not require another fit.

mod fit;
mod geometry;
mod native_mount;
pub mod reconcile;
pub(super) mod shutter;
pub mod wristwatch;

use bevy::prelude::*;

pub use fit::{EyewearFit, measure_eyewear};
/// Whether the original eye and temple positions have been measured for this skin.
pub fn supports_native_eyewear(skin: oren_shared::skins::SkinId) -> bool {
    fit::supports_native_eyewear(skin)
}
pub use geometry::AccessoryGeometry;
pub use native_mount::{OriginalEditorMount, original_editor_mount, original_wing_nodes};
pub use shutter::ShutterFrameSource;

/// The original face's fitted bind surface and the live camera's eye anchor.
#[derive(Component)]
pub struct NativeFaceFit(pub(in crate::view) EyewearFit);

impl NativeFaceFit {
    /// Return the actual head entity and interocular midpoint in its local space.
    pub fn eye_anchor(&self) -> (Entity, Vec3) {
        let [left, right] = self.0.eye_centres;
        (
            self.0.head,
            self.0
                .head_from_model
                .transform_point3((left + right) * 0.5),
        )
    }
}

/// Stable original wardrobe identity; the root integration supplies its slot.
pub const EYEWEAR_ID: &str = "eyewear/round-frame";

/// Stable wardrobe identity for the imported Amazing shutter glasses.
pub const SHUTTER_FRAME_ID: &str = "eyewear/shutter-green";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EyewearStyle {
    Round,
    Shutter,
}

impl EyewearStyle {
    fn id(self) -> &'static str {
        match self {
            Self::Round => EYEWEAR_ID,
            Self::Shutter => SHUTTER_FRAME_ID,
        }
    }

    fn apply_color(self, material: &mut StandardMaterial, color: [f32; 3]) {
        material.base_color = Color::srgb(color[0], color[1], color[2]);
        if self == Self::Shutter {
            let color = material.base_color.to_linear();
            material.base_color = Color::linear_rgb(
                color.red * shutter::SOURCE_GRAY,
                color.green * shutter::SOURCE_GRAY,
                color.blue * shutter::SOURCE_GRAY,
            );
        }
    }
}

/// The original frame is available for each verified humanoid independently of dress style.
pub fn eyewear_item() -> super::WardrobeItem {
    eyewear_wardrobe_item(EyewearStyle::Round)
}

/// The supplied green shutter frame shares the eyewear slot with the original frame.
pub fn shutter_item() -> super::WardrobeItem {
    eyewear_wardrobe_item(EyewearStyle::Shutter)
}

fn eyewear_wardrobe_item(style: EyewearStyle) -> super::WardrobeItem {
    super::WardrobeItem {
        id: style.id().to_owned(),
        slot: "eyewear".to_owned(),
        hides: Vec::new(),
        neutral: 1.0,
    }
}

/// Root of an independently owned accessory, never a body/morph/sole primitive.
#[derive(Component, Clone, Copy, Debug)]
pub struct AccessoryInstance {
    /// Character visual that owns this accessory.
    pub owner: Entity,
    /// Exact active or pending model whose bone owns it.
    pub model: Entity,
}

/// Explicit exclusion marker for mesh collectors that otherwise traverse a model.
/// This mesh has no skin, animation target or body-shape primitive index.
#[derive(Component, Clone, Copy, Debug)]
pub struct AccessoryMeshPart;

/// Spawned handles, also suitable for an explicit replacement/cleanup owner.
#[derive(Clone, Debug)]
pub struct AccessoryHandle {
    /// Accessory entity; despawning it removes the attachment.
    pub entity: Entity,
    /// Newly generated geometry, independent of any source skin mesh.
    pub mesh: Handle<Mesh>,
    /// Material unique to this instance, so recolouring cannot affect another owner.
    pub material: Handle<StandardMaterial>,
}

/// Create an opaque, unbranded frame with open lenses. No borrowed textures or
/// transparent-material sorting are needed. `color` is finite sRGB in [0, 1].
/// Call after `measure_eyewear`; the head must still belong to the supplied model.
pub fn spawn_eyewear(
    world: &mut World,
    owner: Entity,
    model: Entity,
    fit: &EyewearFit,
    color: [f32; 3],
) -> Result<AccessoryHandle, &'static str> {
    spawn_frame(world, owner, model, fit, EyewearStyle::Round, color)
}

fn spawn_frame(
    world: &mut World,
    owner: Entity,
    model: Entity,
    fit: &EyewearFit,
    style: EyewearStyle,
    color: [f32; 3],
) -> Result<AccessoryHandle, &'static str> {
    if !color
        .into_iter()
        .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
    {
        return Err("invalid accessory colour");
    }
    let matching_head = if world.get::<super::supplied::NativeModel>(model).is_some() {
        super::supplied::head(world, model).is_some_and(|head| head.bone == fit.head)
    } else {
        world.get::<Name>(fit.head).map(Name::as_str) == Some("Head")
    };
    if world.get_entity(owner).is_err()
        || world.get_entity(model).is_err()
        || !belongs_to(world, model, owner)
        || !belongs_to(world, fit.head, model)
        || !matching_head
    {
        return Err("accessory belongs to a missing or foreign head");
    }
    if !world.contains_resource::<Assets<Mesh>>()
        || !world.contains_resource::<Assets<StandardMaterial>>()
    {
        return Err("accessory render assets unavailable");
    }
    let (mesh, mut material) = match style {
        EyewearStyle::Round => (
            fit.geometry()?.mesh()?,
            StandardMaterial {
                perceptual_roughness: 0.4,
                metallic: 0.08,
                ..default()
            },
        ),
        EyewearStyle::Shutter => shutter::fitted(world, fit)?,
    };
    style.apply_color(&mut material, color);
    let mesh = world.resource_mut::<Assets<Mesh>>().add(mesh);
    let material = world
        .resource_mut::<Assets<StandardMaterial>>()
        .add(material);
    let entity = world
        .spawn((
            Name::new(format!("Accessory:{}", style.id())),
            AccessoryInstance { owner, model },
            AccessoryMeshPart,
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            Transform::IDENTITY,
            Visibility::Inherited,
            ChildOf(fit.head),
        ))
        .id();
    Ok(AccessoryHandle {
        entity,
        mesh,
        material,
    })
}

fn belongs_to(world: &World, mut entity: Entity, model: Entity) -> bool {
    for _ in 0..128 {
        if entity == model {
            return true;
        }
        let Some(parent) = world.get::<ChildOf>(entity) else {
            return false;
        };
        entity = parent.parent();
    }
    false
}
