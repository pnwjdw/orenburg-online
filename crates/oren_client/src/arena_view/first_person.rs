//! First-person poses share the ordinary gameplay camera and local body mask.

pub(crate) mod cabin;

use super::{CameraObstacles, FollowCamera, camera_segment};
use crate::{
    appearance_ui::AppearanceEditor,
    client_input::InputRuntime,
    map_view::MapCameraQuery,
    replication::{ClientWorld, VehicleFrame},
    settings_ui::SettingsRuntime,
    vehicle_gallery::WorldCars,
};
use bevy::{
    camera::CameraUpdateSystems,
    ecs::system::SystemParam,
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        mesh::{RenderMesh, RenderMeshBufferInfo, allocator::MeshAllocator},
        render_asset::RenderAssets,
    },
    transform::{TransformSystems, helper::TransformHelper},
};
use oren_characters::view::{
    CharacterViewFrame, CharacterVisual, FirstPersonBodyMaskStep, FirstPersonBodyView,
    PreparedFirstPersonBody, SurfaceScene, accessories::NativeFaceFit,
};
use oren_shared::{NetId, PlayerSnapshot};
use std::sync::{Arc, Mutex};

const EYE_NEAR_M: f32 = 0.045;

#[derive(Clone, Default, Resource)]
pub(crate) struct EyeUploads(Arc<Mutex<UploadProbes>>);

#[derive(Default)]
struct UploadProbes {
    front: UploadProbe,
    rear: UploadProbe,
}

#[derive(Default)]
struct UploadProbe {
    requested: Option<PreparedFirstPersonBody>,
    uploaded: Option<PreparedFirstPersonBody>,
}

impl UploadProbe {
    fn request(&mut self, requested: Option<PreparedFirstPersonBody>) {
        if self.requested != requested {
            self.requested = requested;
            self.uploaded = None;
        }
    }

    fn observe(&mut self, resident: impl Fn(&AssetId<Mesh>) -> bool) {
        self.uploaded = self
            .requested
            .as_ref()
            .filter(|model| model.meshes().iter().all(resident))
            .cloned();
    }
}

/// Apply the first-person camera after the character's body mask is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub(crate) struct EyePresentationStep;

pub(crate) fn install(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    let uploads = EyeUploads::default();
    render
        .insert_resource(uploads.clone())
        .add_systems(Render, observe_mesh_uploads.in_set(RenderSystems::Prepare));
    app.insert_resource(uploads)
        .init_resource::<EyeFrame>()
        .add_systems(
            PostUpdate,
            (
                request_pose.before(FirstPersonBodyMaskStep),
                present_eye
                    .in_set(EyePresentationStep)
                    .after(FirstPersonBodyMaskStep)
                    .before(CameraUpdateSystems)
                    .before(TransformSystems::Propagate),
            ),
        );
}

#[derive(Default, Resource)]
pub(super) struct EyeFrame {
    owner: Option<NetId>,
    cabin: Option<cabin::CabinEye>,
    rear_cabin: bool,
    pub(super) previous_on_foot_camera: Option<Entity>,
}

#[derive(SystemParam)]
struct EyeTarget<'w> {
    input: Res<'w, InputRuntime>,
    world: Res<'w, ClientWorld>,
    players: Res<'w, CharacterViewFrame>,
    vehicles: Res<'w, VehicleFrame>,
    cars: Option<Res<'w, WorldCars>>,
    live_cabin: Option<Res<'w, cabin::LiveCabin>>,
    editor: Option<Res<'w, AppearanceEditor>>,
}

impl EyeTarget<'_> {
    fn choice(&self) -> Option<(NetId, Option<cabin::CabinEye>)> {
        if self.world.free_camera {
            return None;
        }
        if self
            .editor
            .as_deref()
            .is_some_and(AppearanceEditor::showing)
        {
            return None;
        }
        let identity = self.world.identity.as_ref()?;
        let player = self
            .players
            .0
            .iter()
            .find(|player| player.identity.entity == identity.entity && player.health > 0.0)?;
        let latest = self.world.snapshots.latest();
        if let Some(seat) = self.input.cabin_camera_requested() {
            self.live_cabin.as_ref()?;
            self.cars.as_ref()?.stock_cabin_root(seat.id())?;
            let eye = cabin::CabinEye::resolve(
                seat,
                identity.player,
                &latest?.vehicles,
                &self.vehicles.0,
            )?;
            return Some((player.identity.entity, Some(eye)));
        }
        let seated =
            |car: &oren_shared::VehicleSnapshot| car.occupants.contains(&Some(identity.player));
        (self.input.first_person_requested()
            && !self.vehicles.0.iter().any(seated)
            && !latest.is_some_and(|snapshot| snapshot.vehicles.iter().any(seated)))
        .then_some((player.identity.entity, None))
    }
}

fn request_pose(
    target: EyeTarget,
    camera: Query<&Projection, With<FollowCamera>>,
    visuals: Query<&CharacterVisual>,
    uploads: Res<EyeUploads>,
    mut choice: ResMut<EyeFrame>,
    mut body: ResMut<FirstPersonBodyView>,
) {
    let (owner, cabin) = target
        .choice()
        .filter(|_| matches!(camera.single(), Ok(Projection::Perspective(_))))
        .map_or((None, None), |(owner, cabin)| (Some(owner), cabin));
    let rear_cabin = cabin.is_some()
        && target
            .input
            .cabin_camera_requested()
            .is_some_and(cabin::CabinSeatKey::is_driver)
        && owner.is_some_and(|owner| {
            visuals.iter().any(|visual| {
                visual.id() == owner
                    && visual.visible_skin().is_some_and(|id| {
                        id.get() == oren_characters::supplied_skins::ACCDGIRL.skin_id
                    })
            })
        });
    let (front, rear) = uploads.0.lock().map_or_else(
        |_| (None, None),
        |probe| (probe.front.uploaded.clone(), probe.rear.uploaded.clone()),
    );
    choice.owner = owner;
    choice.cabin = cabin;
    choice.rear_cabin = rear_cabin;
    body.request_with_rear(
        owner,
        rear_cabin.then_some(target.input.vehicle_camera().1),
        owner.and(front),
        owner.and(rear),
    );
}

fn observe_mesh_uploads(
    uploads: Res<EyeUploads>,
    meshes: Res<RenderAssets<RenderMesh>>,
    allocation: Res<MeshAllocator>,
) {
    if let Ok(mut probe) = uploads.0.lock() {
        let resident = |id: &AssetId<Mesh>| {
            meshes.get(*id).is_some_and(|mesh| {
                matches!(&mesh.buffer_info, RenderMeshBufferInfo::Indexed { count, .. } if *count > 0)
                    && allocation.mesh_vertex_slice(id).is_some()
                    && allocation.mesh_index_slice(id).is_some()
            })
        };
        probe.front.observe(resident);
        probe.rear.observe(resident);
    }
}

#[derive(SystemParam)]
struct EyeRig<'w, 's> {
    choice: ResMut<'w, EyeFrame>,
    visuals: Query<'w, 's, &'static CharacterVisual>,
    faces: Query<'w, 's, &'static NativeFaceFit>,
    orbit_optics: Local<'s, Option<OrbitOptics>>,
}

impl EyeRig<'_, '_> {
    fn anchor(&self, owner: NetId) -> Option<(Entity, Vec3)> {
        let model = self
            .visuals
            .iter()
            .find(|visual| visual.id() == owner)?
            .active_model()?;
        Some(self.faces.get(model).ok()?.eye_anchor())
    }
}

type CameraPose<'w, 's> =
    Query<'w, 's, (Entity, &'static mut Transform, &'static mut Projection), With<FollowCamera>>;
type EyeTransforms<'w, 's> = ParamSet<
    'w,
    's,
    (
        TransformHelper<'static, 'static>,
        CameraPose<'static, 'static>,
    ),
>;

#[derive(Clone, Copy)]
struct OrbitOptics {
    entity: Entity,
    fov: f32,
    near: f32,
}

#[derive(SystemParam)]
struct EyeObstacles<'w> {
    scene: Res<'w, SurfaceScene>,
    city: MapCameraQuery<'w>,
}

fn present_eye(
    target: EyeTarget,
    body: Res<FirstPersonBodyView>,
    uploads: Res<EyeUploads>,
    optics: Option<Res<SettingsRuntime>>,
    mut rig: EyeRig,
    obstacles: EyeObstacles,
    mut transforms: EyeTransforms,
) {
    let player = rig.choice.owner.and_then(|owner| {
        target
            .players
            .0
            .iter()
            .find(|player| player.identity.entity == owner)
    });
    if let Ok(mut probe) = uploads.0.lock() {
        let owner = player.map(|player| player.identity.entity);
        probe.front.request(
            owner
                .and_then(|owner| body.front_prepared_for(owner))
                .cloned(),
        );
        probe.rear.request(
            owner
                .and_then(|owner| body.rear_prepared_for(owner))
                .cloned(),
        );
    }
    let pose = player
        .filter(|player| body.applied_for(player.identity.entity))
        .map(|player| {
            if let Some(cabin) = rig.choice.cabin {
                let (_, requested_back) = target.input.vehicle_camera();
                let looking_back = if rig.choice.rear_cabin {
                    body.applied_rear_for(player.identity.entity)
                } else {
                    requested_back
                };
                let aim = cabin.aim(target.input.view_yaw, target.input.view_pitch, looking_back);
                return (cabin.position, aim);
            }
            let rig_eye = rig
                .anchor(player.identity.entity)
                .and_then(|(head, offset)| {
                    transforms
                        .p0()
                        .compute_global_transform(head)
                        .ok()
                        .map(|world| world.transform_point(offset))
                });
            let (inside, desired) = in_capsule_eyes(player, rig_eye);
            let eye = camera_segment(
                CameraObstacles {
                    dynamic: &obstacles.scene,
                    city: Some(&obstacles.city),
                },
                inside,
                desired,
            );
            let aim = Quat::from_rotation_y(target.input.view_yaw)
                * Quat::from_rotation_x(target.input.view_pitch);
            (eye, aim)
        });
    let in_cabin = rig.choice.cabin.is_some();
    rig.choice.previous_on_foot_camera = None;
    let orbit_optics = &mut *rig.orbit_optics;
    let mut cameras = transforms.p1();
    let Ok((entity, mut transform, mut projection)) = cameras.single_mut() else {
        *orbit_optics = None;
        return;
    };
    let Projection::Perspective(lens) = &mut *projection else {
        *orbit_optics = None;
        return;
    };
    let settings = optics.as_ref().map(|settings| &settings.current().camera);
    if let Some((eye, aim)) = pose {
        if !orbit_optics.is_some_and(|previous| previous.entity == entity) {
            *orbit_optics = Some(OrbitOptics {
                entity,
                fov: lens.fov,
                near: lens.near,
            });
        }
        transform.translation = eye;
        transform.rotation = aim;
        if !in_cabin {
            rig.choice.previous_on_foot_camera = Some(entity);
        }
        lens.fov = settings
            .map_or(85.0, |camera| camera.first_person_fov_degrees)
            .to_radians();
        // Keep the same far plane and other production projection values.
        let near = if in_cabin {
            cabin::near_for_view(lens.fov, lens.aspect_ratio)
        } else {
            EYE_NEAR_M
        };
        lens.near = lens.near.min(near);
    } else if let Some(previous) = orbit_optics
        .take()
        .filter(|previous| previous.entity == entity)
    {
        lens.fov = settings.map_or(previous.fov, |camera| camera.fov_degrees.to_radians());
        lens.near = previous.near;
    }
}

fn in_capsule_eyes(player: &PlayerSnapshot, measured: Option<Vec3>) -> (Vec3, Vec3) {
    if let Some(eyes) = super::water::eyes(player, measured) {
        return eyes;
    }
    let centre = Vec3::from_array(player.position);
    let top = centre.y + player.capsule_height * 0.5;
    let fallback = centre.with_y(top - 0.13);
    let desired = measured
        .filter(|point| point.is_finite())
        .map_or(fallback, |point| {
            (centre
                + (point - centre)
                    .with_y(0.0)
                    .clamp_length_max(player.capsule_radius * 0.55))
            .with_y(
                point
                    .y
                    .clamp(centre.y + player.capsule_height * 0.18, top - 0.07),
            )
        });
    (fallback, desired)
}
