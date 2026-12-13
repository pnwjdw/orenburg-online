//! Character presentation consumes owned snapshots and never touches the server world.

use bevy::prelude::*;
use oren_shared::{MotionTransition, NetId, PlayerSnapshot, Validate};
use std::collections::{BTreeMap, BTreeSet};
pub mod accessories;
mod arm_pose;
mod assets;
mod cloth;
mod directional;
mod first_person_mask;
mod first_person_view;
mod foot_plant;
mod greeting;
mod layer_pose;
mod models;

mod seating;
mod supplied;
mod swimming;
pub use arm_pose::{ArmTarget, ArmTargets};
pub use supplied::native_support_joint_world_matrices;
pub use supplied::{load_supplied_gltf, mesh_without_neutral_vertex_color};
pub use swimming::swimming_eye;
mod surface_scene;
mod wardrobe;
pub use assets::parse_shapes;
pub use assets::{
    AppearanceTargets, CharacterAssets, CharacterNodeSource, DirectionalSource, PrimitiveShapes,
    SkinWardrobe, SnapshotSkinDemand, WardrobeItem, Worn,
};
pub use first_person_view::{
    FirstPersonBodyMaskStep, FirstPersonBodyView, PreparedFirstPersonBody,
};
pub use foot_plant::{
    BodyClearance, FootContact, FootPlant, TerrainContact, TerrainKind, TerrainMode, TerrainProbe,
    TerrainProbeKind, TerrainReason, TerrainSample,
};
pub use greeting::RaisedHands;
pub use models::{
    AnimationPreview, CharacterPlayback, LayerOverride, LayerOverrides, LayerPlayback, LayerSample,
    MotionClock,
};
use oren_shared::skins::SkinId;
pub use surface_scene::{
    CharacterSurfaceFrame, CharacterSurfaceStep, SurfaceBlock, SurfaceBlockReason, SurfaceHit,
    SurfaceQuery, SurfaceQueryError, SurfaceScene,
};
pub use wardrobe::{
    Appearance, Outfit, effective_outfit, from_look, linear_factor, primitive_visible, shaped,
    to_look,
};

/// Interpolated, client-owned state supplied before [`CharacterViewStep`].
#[derive(Default, Resource)]
pub struct CharacterViewFrame(pub Vec<PlayerSnapshot>);

/// Cabin orientation for each seated character in the same interpolated frame.
#[derive(Default, Resource)]
pub struct CharacterSeatFrame(pub BTreeMap<NetId, Quat>);

/// Reliable physical changes delivered before [`CharacterViewStep`], separate from chat history.
#[derive(Default, Resource)]
pub struct CharacterMotionEvents {
    /// Latest authoritative snapshot tick used to age delayed transitions.
    pub tick: u64,
    /// Bounded events drained by the client transport; each owner deduplicates its serials.
    pub events: Vec<(NetId, MotionTransition)>,
}

/// Synchronize render entities after the application's snapshot producer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct CharacterViewStep;

/// Read-only observations of evaluated animation curves, before procedural pose corrections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub struct CharacterRawPoseStep;

/// A visible authoritative character; its identity never uses a raw ECS index.
#[derive(Component)]
pub struct CharacterVisual {
    id: NetId,
    height: f32,
    radius: f32,
    standing_height: f32,
    skin: SkinId,
    active_model: Option<Entity>,
    pending_model: Option<Entity>,
}

impl CharacterVisual {
    /// Stable replicated identity for picking and render diagnostics.
    pub fn id(&self) -> NetId {
        self.id
    }
    /// Skin actually posed and visible, rather than an outstanding asynchronous request.
    pub fn visible_skin(&self) -> Option<SkinId> {
        self.active_model.map(|_| self.skin)
    }
    /// Current posed model root, excluding asynchronous replacements that are still hidden.
    pub fn active_model(&self) -> Option<Entity> {
        self.active_model
    }
}

/// Install verified shared skins, authored motion playback and a bounded loading fallback.
pub struct CharacterViewPlugin;
impl Plugin for CharacterViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CharacterViewFrame>()
            .init_resource::<CharacterSeatFrame>()
            .init_resource::<CharacterMotionEvents>()
            .init_resource::<CharacterSurfaceFrame>()
            .init_resource::<SurfaceScene>()
            .init_resource::<CharacterAssets>()
            .init_resource::<assets::demand::Demand>()
            .init_resource::<supplied::NativeMeshes>()
            .init_resource::<accessories::ShutterFrameSource>()
            .configure_sets(Update, CharacterSurfaceStep.before(CharacterViewStep))
            .add_systems(
                Update,
                surface_scene::synchronize.in_set(CharacterSurfaceStep),
            )
            .add_observer(models::bind_model)
            .add_observer(supplied::on_ready)
            .add_systems(Startup, (assets::load, accessories::shutter::load))
            .add_systems(Update, assets::prepare_graph.before(CharacterViewStep))
            .add_systems(
                Update,
                assets::demand::update
                    .after(CharacterSurfaceStep)
                    .before(CharacterViewStep)
                    .run_if(resource_exists::<SnapshotSkinDemand>),
            )
            .add_systems(
                Update,
                supplied::instantiate_loaded_scenes.after(CharacterViewStep),
            )
            .add_systems(
                Update,
                (sync_characters, models::sync_models)
                    .chain()
                    .in_set(CharacterViewStep),
            )
            .add_systems(Update, (cloth::sway, cloth::hips).after(CharacterViewStep))
            .add_systems(Update, wardrobe::apply_looks.after(CharacterViewStep))
            .add_systems(
                PostUpdate,
                (
                    wardrobe::dress_models,
                    accessories::reconcile::reconcile_eyewear,
                    accessories::wristwatch::reconcile::reconcile_wristwatches,
                )
                    .chain()
                    .before(models::reveal_models),
            )
            .add_systems(
                PostUpdate,
                models::reveal_models
                    .after(bevy_app::AnimationSystems)
                    .before(CharacterRawPoseStep),
            )
            .add_systems(
                PostUpdate,
                models::synchronize_phase
                    .after(bevy::animation::advance_animations)
                    .before(bevy::animation::animate_targets),
            )
            .configure_sets(
                PostUpdate,
                CharacterRawPoseStep
                    .after(bevy::animation::animate_targets)
                    .before(layer_pose::compensate),
            )
            .add_systems(
                PostUpdate,
                layer_pose::compensate
                    .after(bevy::animation::animate_targets)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                foot_plant::correct
                    .after(layer_pose::compensate)
                    .after(models::reveal_models)
                    .before(TransformSystems::Propagate),
            )
            .init_resource::<arm_pose::ArmTargets>()
            .add_systems(
                PostUpdate,
                arm_pose::reach
                    .after(foot_plant::correct)
                    .before(supplied::pose)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                greeting::pose
                    .after(arm_pose::reach)
                    .before(supplied::pose)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                supplied::pose
                    .after(foot_plant::correct)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                swimming::align
                    .after(supplied::pose)
                    .before(seating::align)
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                seating::align
                    .after(supplied::pose)
                    .before(TransformSystems::Propagate),
            );
        first_person_view::install(app);
    }
}

type CapsuleRoots<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut CharacterVisual,
        &'static mut Transform,
        Option<&'static Mesh3d>,
        Option<&'static MeshMaterial3d<StandardMaterial>>,
    ),
>;

fn sync_characters(
    mut commands: Commands,
    frame: Res<CharacterViewFrame>,
    seats: Option<Res<CharacterSeatFrame>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut visuals: CapsuleRoots,
) {
    let ids: BTreeSet<_> = frame
        .0
        .iter()
        .map(|player| player.identity.entity)
        .collect();
    for (entity, visual, _, mesh, material) in &visuals {
        if !ids.contains(&visual.id) {
            if let Some(mesh) = mesh {
                meshes.remove(mesh.0.id());
            }
            if let Some(material) = material {
                materials.remove(material.0.id());
            }
            commands.entity(entity).despawn();
        }
    }
    for player in &frame.0 {
        if let Err(error) = player.validate() {
            warn!("Character view: {error}");
            continue;
        }
        let rotation = seats
            .as_ref()
            .and_then(|seats| seats.0.get(&player.identity.entity).copied())
            .unwrap_or_else(|| Quat::from_rotation_y(player.body_yaw));
        if let Some((_, mut visual, mut transform, mesh, _)) = visuals
            .iter_mut()
            .find(|(_, visual, _, _, _)| visual.id == player.identity.entity)
        {
            transform.translation = Vec3::from_array(player.position);
            transform.rotation = rotation;
            visual.standing_height = player.standing_height;
            if visual.height != player.capsule_height || visual.radius != player.capsule_radius {
                // Replace the owned asset in place; posture changes cannot grow Assets forever.
                if let Some(mesh) = mesh
                    && let Some(mut asset) = meshes.get_mut(&mesh.0)
                {
                    *asset = Mesh::from(Capsule3d::new(
                        player.capsule_radius,
                        player.capsule_height - 2.0 * player.capsule_radius,
                    ));
                }
                visual.height = player.capsule_height;
                visual.radius = player.capsule_radius;
            }
        } else {
            commands.spawn((
                CharacterVisual {
                    id: player.identity.entity,
                    height: player.capsule_height,
                    radius: player.capsule_radius,
                    standing_height: player.standing_height,
                    skin: player.skin,
                    active_model: None,
                    pending_model: None,
                },
                Mesh3d(meshes.add(Capsule3d::new(
                    player.capsule_radius,
                    player.capsule_height - 2.0 * player.capsule_radius,
                ))),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: Color::srgb(0.12, 0.43, 0.72),
                    perceptual_roughness: 0.7,
                    ..Default::default()
                })),
                Transform::from_translation(Vec3::from_array(player.position))
                    .with_rotation(rotation),
            ));
        }
    }
}
