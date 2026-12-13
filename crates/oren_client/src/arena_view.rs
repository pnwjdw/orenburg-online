//! Render exactly the received development-ground geometry, including atomic reloads.

use crate::{
    appearance_ui::{AppearanceEditor, InspectionView},
    client_input::{InputRuntime, VehicleCameraDistance},
    map_view::MapCameraQuery,
    replication::{ClientWorld, VehicleFrame},
};
use bevy::{ecs::system::SystemParam, prelude::*};
use oren_characters::view::{
    CharacterSurfaceFrame, CharacterSurfaceStep, CharacterViewFrame, CharacterVisual, SurfaceQuery,
    SurfaceScene, accessories::NativeFaceFit,
};
use oren_shared::{NetId, SurfacePose, SurfaceShape};
use std::collections::BTreeMap;
use vehicle_chase::{ChaseInput, VehicleChase, chassis_direction};

pub(crate) mod first_person;
pub(crate) mod free_camera;
mod vehicle_chase;
pub(crate) mod water;

#[derive(Default, Resource)]
struct RenderedArena {
    bodies: BTreeMap<NetId, RenderedBody>,
}

struct RenderedBody {
    entity: Entity,
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
    shape: SurfaceShape,
    pose: SurfacePose,
    color: [f32; 3],
}

#[derive(Component)]
pub(crate) struct FollowCamera;

/// Lets the normal seated camera follow the vehicle's heading.
#[derive(Resource)]
pub(crate) struct LiveVehicleChase;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub(crate) struct FollowCameraStep;

/// Owned arena geometry that source inspections may temporarily hide and restore.
#[derive(Component)]
pub(crate) struct ArenaMesh;

pub(crate) struct ArenaViewPlugin;
impl Plugin for ArenaViewPlugin {
    fn build(&self, app: &mut App) {
        water::install(app);
        app.init_resource::<RenderedArena>().add_systems(
            Update,
            (sync_arena, follow_character.in_set(FollowCameraStep))
                .after(crate::update_bridge)
                .after(CharacterSurfaceStep),
        );
    }
}

fn sync_arena(
    mut commands: Commands,
    world: Res<ClientWorld>,
    frame: Res<CharacterSurfaceFrame>,
    mut rendered: ResMut<RenderedArena>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    textures: Option<Res<crate::surface_textures::SurfaceTextures>>,
) {
    let latest = world.snapshots.latest();
    let definition = latest.and_then(|snapshot| snapshot.arena.as_ref());
    let bodies = if frame.stamp.is_some() {
        frame.bodies.as_slice()
    } else {
        &[]
    };
    let is_arena = |id| {
        latest.is_none_or(|snapshot| {
            snapshot
                .vehicles
                .binary_search_by_key(&id, |vehicle| vehicle.id)
                .is_err()
        })
    };
    rendered.bodies.retain(|id, body| {
        if is_arena(*id)
            && bodies
                .iter()
                .any(|surface| surface.key.id == *id && surface.shape.cuboid_size().is_some())
        {
            true
        } else {
            commands.entity(body.entity).despawn();
            meshes.remove(body.mesh.id());
            materials.remove(body.material.id());
            false
        }
    });
    for (surface, size) in bodies
        .iter()
        .filter(|surface| is_arena(surface.key.id))
        .filter_map(|surface| Some((surface, surface.shape.cuboid_size()?)))
    {
        let color = definition
            .and_then(|arena| {
                arena
                    .boxes
                    .iter()
                    .find(|body| body.name == surface.data_name)
            })
            .map_or([0.5, 0.5, 0.5], |body| body.color);
        let masonry = surface.data_name.contains("wall");
        let transform = Transform::from_translation(Vec3::from_array(surface.pose.position))
            .with_rotation(Quat::from_array(surface.pose.rotation).normalize());
        if let Some(body) = rendered.bodies.get_mut(&surface.key.id) {
            if body.shape != surface.shape {
                meshes.remove(body.mesh.id());
                body.mesh = meshes.add(Cuboid::new(size[0], size[1], size[2]));
                body.shape = surface.shape;
                commands
                    .entity(body.entity)
                    .insert(Mesh3d(body.mesh.clone()));
            }
            if body.color != color {
                if masonry && textures.is_some() {
                    body.color = color;
                } else if let Some(mut material) = materials.get_mut(&body.material) {
                    material.base_color = Color::srgb(color[0], color[1], color[2]);
                }
                body.color = color;
            }
            if body.pose != surface.pose {
                commands.entity(body.entity).insert(transform);
                body.pose = surface.pose;
            }
        } else {
            let mesh = meshes.add(Cuboid::new(size[0], size[1], size[2]));
            let material = materials.add(crate::surface_textures::material(
                &surface.data_name,
                color,
                Vec3::from_array(size),
                textures.as_deref(),
            ));
            let entity = commands
                .spawn((
                    ArenaMesh,
                    Name::new(surface.data_name.clone()),
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    transform,
                ))
                .id();
            rendered.bodies.insert(
                surface.key.id,
                RenderedBody {
                    entity,
                    mesh,
                    material,
                    shape: surface.shape,
                    pose: surface.pose,
                    color,
                },
            );
        }
    }
}

/// Third-person orbit offset from the chest focus: slightly over the right
/// shoulder, the character fills about a third of the frame height (the earlier
/// 0.45/1.5/5.0 left it a quarter, too small to read the animation).
pub(crate) const ORBIT_OFFSET: Vec3 = Vec3::new(0.40, 1.05, 3.5);
pub(crate) const MIN_ORBIT_DISTANCE: f32 = 1.5;
pub(crate) const MAX_ORBIT_DISTANCE: f32 = 15.0;

#[derive(SystemParam)]
struct Portrait<'w, 's> {
    editor: Option<Res<'w, AppearanceEditor>>,
    visuals: Query<'w, 's, &'static CharacterVisual>,
    faces: Query<'w, 's, &'static NativeFaceFit>,
    bones: Query<'w, 's, &'static GlobalTransform>,
    was_active: Local<'s, bool>,
}

#[derive(SystemParam)]
struct FollowFrame<'w, 's> {
    characters: Res<'w, CharacterViewFrame>,
    vehicles: Option<Res<'w, VehicleFrame>>,
    surfaces: Res<'w, CharacterSurfaceFrame>,
    live_vehicle_chase: Option<Res<'w, LiveVehicleChase>>,
    eye: Option<Res<'w, first_person::EyeFrame>>,
    free_camera_enabled: Option<Res<'w, free_camera::Enabled>>,
    free_camera: Local<'s, Option<free_camera::FlightPose>>,
    chase: Local<'s, VehicleChase>,
    was_looking_back: Local<'s, bool>,
}

#[derive(SystemParam)]
struct FollowSurfaces<'w> {
    dynamic: Res<'w, SurfaceScene>,
    city: MapCameraQuery<'w>,
}

impl FollowFrame<'_, '_> {
    fn cabin_focus(&self, player: oren_shared::PlayerId) -> Option<OccupiedCabin> {
        let car = self
            .vehicles
            .as_ref()?
            .0
            .iter()
            .find(|car| car.occupants.contains(&Some(player)))?;
        let shell = self
            .surfaces
            .bodies
            .iter()
            .find(|body| body.key.id == car.id)?;
        let rotation = Quat::from_array(shell.pose.rotation);
        let (heading, forward_speed_mps) =
            chassis_direction(rotation, Vec3::from_array(car.velocity));
        Some(OccupiedCabin {
            id: car.id,
            heading,
            forward_speed_mps,
            orbit: CabinOrbit::new(
                Vec3::from_array(shell.pose.position),
                rotation,
                Vec3::from_array(shell.shape.outer_size()),
            ),
        })
    }
}

struct OccupiedCabin {
    id: NetId,
    heading: Option<f32>,
    forward_speed_mps: f32,
    orbit: CabinOrbit,
}

struct CabinOrbit {
    cast_origin: Vec3,
    look_at: Vec3,
    offset: Vec3,
    look_back_yaw: Option<f32>,
}

impl CabinOrbit {
    fn new(centre: Vec3, rotation: Quat, size: Vec3) -> Self {
        let top = (rotation * Vec3::X).y.abs() * size.x * 0.5
            + (rotation * Vec3::Y).y.abs() * size.y * 0.5
            + (rotation * Vec3::Z).y.abs() * size.z * 0.5;
        let distance = (size.z * 1.45).clamp(6.0, 19.0);
        let front = rotation * Vec3::NEG_Z;
        let look_back_yaw =
            (front.x * front.x + front.z * front.z > 0.0001).then(|| front.x.atan2(front.z));
        Self {
            // Start obstruction rays above the shell while the camera looks at its centre.
            cast_origin: centre + Vec3::Y * (top + 0.26),
            look_at: centre,
            offset: Vec3::new(0.5, distance * 0.28, distance),
            look_back_yaw,
        }
    }

    fn desired(
        &self,
        distance: VehicleCameraDistance,
        view_yaw: f32,
        view_pitch: f32,
        look_back: bool,
    ) -> Vec3 {
        let scale = match distance {
            VehicleCameraDistance::Near => 0.72,
            VehicleCameraDistance::Medium => 1.0,
            VehicleCameraDistance::Far | VehicleCameraDistance::Cabin(_) => 1.32,
        };
        let (yaw, pitch) = if look_back {
            (
                self.look_back_yaw
                    .unwrap_or(view_yaw + std::f32::consts::PI),
                0.0,
            )
        } else {
            (view_yaw, view_pitch)
        };
        let orbit = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        self.cast_origin + orbit * (self.offset * Vec3::new(1.0, scale, scale))
    }
}

impl Portrait<'_, '_> {
    fn eye_position(&self, owner: NetId) -> Option<Vec3> {
        let model = self
            .visuals
            .iter()
            .find(|visual| visual.id() == owner)?
            .active_model()?;
        let (head, local) = self.faces.get(model).ok()?.eye_anchor();
        Some(self.bones.get(head).ok()?.transform_point(local))
    }
}

fn follow_character(
    world: Res<ClientWorld>,
    mut frame: FollowFrame,
    mut input: ResMut<InputRuntime>,
    time: Res<Time>,
    surfaces: FollowSurfaces,
    mut portrait: Portrait,
    mut cameras: Query<(Entity, &mut Transform), With<FollowCamera>>,
) {
    if frame.free_camera_enabled.is_some() && world.free_camera {
        for (_, mut transform) in &mut cameras {
            let view = frame.free_camera.or_else(|| {
                free_camera::FlightPose::from_camera(transform.translation, transform.rotation)
            });
            if let Some(mut view) = view {
                view.step(input.free_camera_input(), time.delta_secs());
                transform.translation = view.position();
                transform.rotation = view.orientation();
                *frame.free_camera = Some(view);
            }
        }
        return;
    }
    let flight_ended = frame.free_camera.take().is_some();
    let Some(player) = world.identity.as_ref().and_then(|identity| {
        frame
            .characters
            .0
            .iter()
            .find(|player| player.identity.entity == identity.entity)
    }) else {
        frame.chase.reset();
        *frame.was_looking_back = false;
        return;
    };
    let inspection = portrait
        .editor
        .as_deref()
        .and_then(AppearanceEditor::inspection_view);
    let cabin = frame.cabin_focus(player.identity.player);
    if cabin.is_none() {
        frame.chase.reset();
    }
    let (vehicle_distance, look_back) = input.vehicle_camera();
    let using_cabin = inspection.is_none() && cabin.is_some();
    let looking_back = using_cabin && look_back;
    let switched_view = using_cabin && looking_back != *frame.was_looking_back;
    *frame.was_looking_back = looking_back;

    let (focus, desired, target) = if let Some(view) = inspection {
        let (focus, angle, offset) = match view {
            InspectionView::Face(angle) => {
                let head = portrait.eye_position(player.identity.entity).map_or_else(
                    || {
                        Vec3::from_array(player.position)
                            + Vec3::Y * (player.capsule_height * 0.5 - 0.13)
                    },
                    |eyes| eyes - Vec3::Y * 0.03,
                );
                (head, angle, Vec3::new(0.0, 0.04, -0.85))
            }
            InspectionView::Body(angle) => {
                let focus = Vec3::from_array(player.position) + Vec3::Y * 0.11;
                (focus, angle, Vec3::new(0.0, 0.30, -3.20))
            }
        };
        let orbit = Quat::from_rotation_y(player.body_yaw + angle);
        (focus, focus + orbit * offset, focus)
    } else if let Some(cabin) = cabin {
        let [yaw, pitch] = if frame.live_vehicle_chase.is_some() {
            let (mouse_radians, pointer_owned) = input.vehicle_mouse_look();
            let aim = frame.chase.aim(ChaseInput {
                id: cabin.id,
                heading: cabin.heading,
                forward_speed_mps: cabin.forward_speed_mps,
                dt: time.delta_secs(),
                mouse_radians,
                pointer_owned,
                looking_back,
            });
            let aim = if matches!(vehicle_distance, VehicleCameraDistance::Cabin(_)) {
                frame.chase.cabin_aim(
                    cabin.heading,
                    first_person::cabin::YAW_LIMIT,
                    first_person::cabin::PITCH_LIMIT,
                )
            } else {
                aim
            };
            // The camera controller returns absolute angles. Keep its normal aim
            // for the next on-foot frame, including an exit while C is held.
            input.view_yaw = aim[0].rem_euclid(std::f32::consts::TAU);
            input.view_pitch = aim[1];
            aim
        } else {
            [input.view_yaw, input.view_pitch]
        };
        (
            cabin.orbit.cast_origin,
            cabin
                .orbit
                .desired(vehicle_distance, yaw, pitch, looking_back),
            cabin.orbit.look_at,
        )
    } else if let Some((focus, desired)) = water::orbit(
        player,
        input.view_yaw,
        input.view_pitch,
        input.orbit_distance,
    ) {
        (focus, desired, focus)
    } else {
        let focus = Vec3::from_array(player.position) + Vec3::Y * (player.capsule_height * 0.3);
        let focus = armed_focus(
            CameraObstacles {
                dynamic: &surfaces.dynamic,
                city: Some(&surfaces.city),
            },
            focus,
            input.view_yaw,
            world.weapons.armed(),
        );
        let orbit = Quat::from_rotation_y(input.view_yaw) * Quat::from_rotation_x(input.view_pitch);
        let offset = ORBIT_OFFSET * (input.orbit_distance / ORBIT_OFFSET.length());
        (focus, focus + orbit * offset, focus)
    };
    let obstacles = CameraObstacles {
        dynamic: &surfaces.dynamic,
        city: Some(&surfaces.city),
    };
    for (entity, mut transform) in &mut cameras {
        // The eye pass overwrites the same Transform after this system. Its
        // position lies inside the capsule and cannot seed orbit smoothing.
        let previous_eye = !using_cabin
            && frame
                .eye
                .as_ref()
                .is_some_and(|eye| eye.previous_on_foot_camera == Some(entity));
        transform.translation = if matches!(inspection, Some(InspectionView::Face(_))) {
            face_camera_position(obstacles, focus, desired)
        } else if inspection.is_some()
            || *portrait.was_active
            || switched_view
            || flight_ended
            || previous_eye
        {
            unobstructed_camera(obstacles, focus, desired)
        } else {
            camera_follow_position(
                obstacles,
                focus,
                desired,
                transform.translation,
                time.delta_secs(),
            )
        };
        if transform.translation.distance(target) > 0.05 {
            transform.look_at(target, Vec3::Y);
        } else {
            // A camera squeezed onto its target still faces the view.
            transform.rotation =
                Quat::from_rotation_y(input.view_yaw) * Quat::from_rotation_x(input.view_pitch);
        }
    }
    *portrait.was_active = inspection.is_some();
}

#[derive(Clone, Copy)]
struct CameraObstacles<'a, 'w> {
    dynamic: &'a SurfaceScene,
    city: Option<&'a MapCameraQuery<'w>>,
}

const MAX_CAMERA_SWEEP_M: f32 = 64.0;

/// Shoulder focus while armed, clipped by the same obstacles as the camera,
/// so a wall beside the player never swallows it.
fn armed_focus(obstacles: CameraObstacles<'_, '_>, base: Vec3, view_yaw: f32, armed: bool) -> Vec3 {
    let shifted = crate::weapon_view::shoulder_focus(base, view_yaw, armed);
    if shifted == base {
        return base;
    }
    camera_segment(obstacles, base, shifted)
}

fn face_camera_position(obstacles: CameraObstacles<'_, '_>, focus: Vec3, desired: Vec3) -> Vec3 {
    let position = camera_segment(obstacles, focus, desired);
    if position.distance_squared(focus) >= 0.48 * 0.48 {
        position
    } else {
        unobstructed_camera(obstacles, focus, desired)
    }
}

fn camera_follow_position(
    obstacles: CameraObstacles<'_, '_>,
    focus: Vec3,
    desired: Vec3,
    current: Vec3,
    dt: f32,
) -> Vec3 {
    // Select avoidance from the requested orbit, not last frame's side view:
    // feeding the side position back into selection rotates the avoidance axis.
    let target = unobstructed_camera(obstacles, focus, desired);
    let current = if !current.is_finite() || current.distance(focus) > MAX_CAMERA_SWEEP_M {
        // A map transfer cannot reuse the previous sector's orbit position.
        target
    } else {
        current
    };
    let alpha = 1.0 - (-12.0 * dt).exp();
    let mut smoothed = current.lerp(target, alpha);
    if target.distance(focus) >= 1.5 - 0.00001 && target.distance_squared(desired) > 0.000001 {
        // A temporal chord also cuts inside the safe orbit, even when both
        // endpoints respect its radius. Preserve distance before the safety cast.
        let offset = smoothed - focus;
        if offset.length() < 1.5 {
            smoothed = focus + offset.normalize_or((target - focus).normalize_or(Vec3::Z)) * 1.5;
        }
    }
    // Collision safety takes priority over smoothing when a wall moves into view.
    let safe = camera_segment(obstacles, focus, smoothed);
    if safe.distance(focus) >= MIN_CLEARANCE {
        return safe;
    }
    // Walls on every side (a jump in a corner): look down from above the head
    // rather than put the camera inside the body, where the character vanishes.
    let back = Vec3::new(desired.x - focus.x, 0.0, desired.z - focus.z).normalize_or(Vec3::Z);
    let above = [back * 0.6, back * 0.25, Vec3::ZERO]
        .into_iter()
        .map(|lean| camera_segment(obstacles, focus, focus + Vec3::Y * 1.8 + lean))
        .max_by(|a, b| a.distance(focus).total_cmp(&b.distance(focus)))
        .unwrap_or(safe);
    if above.distance(focus) > safe.distance(focus) {
        let smoothed = camera_segment(obstacles, focus, current.lerp(above, alpha.max(0.25)));
        return if smoothed.distance(focus) >= MIN_CLEARANCE {
            smoothed
        } else {
            above
        };
    }
    safe
}

/// Nearest the camera may come to the chest focus and stay outside the body.
const MIN_CLEARANCE: f32 = 0.75;

fn unobstructed_camera(obstacles: CameraObstacles<'_, '_>, focus: Vec3, desired: Vec3) -> Vec3 {
    if !desired.is_finite() || desired.distance_squared(focus) < 0.000001 {
        return focus;
    }
    let retracted = camera_segment(obstacles, focus, desired);
    let distance = retracted.distance(focus);
    let avoidance_start = desired.distance(focus).min(3.0);
    if distance >= avoidance_start - 0.00001 {
        return retracted;
    }
    // With the character's back against a wall, simple retraction puts the near
    // plane inside the torso. Prefer a clear side view instead of losing the body.
    let direction = (desired - focus).normalize_or(Vec3::Z);
    let right = direction.cross(Vec3::Y).normalize_or(Vec3::X);
    for side in [1.0, -1.0] {
        let candidate =
            camera_segment(obstacles, focus, focus + right * side * 2.0 + Vec3::Y * 0.3);
        if candidate.distance(focus) >= 0.65 {
            // Start the arc while there is still room to turn: a chord between
            // two safe endpoints can move inside the minimum third-person radius.
            let weight =
                ((avoidance_start - distance) / (avoidance_start - 0.5).max(0.01)).clamp(0.0, 1.0);
            let weight = weight * weight * (3.0 - 2.0 * weight);
            let offset = retracted.lerp(candidate, weight) - focus;
            let radius = offset.length().max(1.5);
            let wanted = focus + offset.normalize_or(right * side) * radius;
            return camera_segment(obstacles, focus, wanted);
        }
    }
    retracted
}

fn camera_segment(obstacles: CameraObstacles<'_, '_>, focus: Vec3, desired: Vec3) -> Vec3 {
    let offset = desired - focus;
    let distance = offset.length();
    if distance < 0.001 || !distance.is_finite() {
        return focus;
    }
    let direction = offset / distance;
    let right = direction.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(direction).normalize_or(Vec3::Y);
    let mut allowed = obstacles
        .city
        .and_then(|map| map.clip(focus, desired))
        .map_or(distance, |bound| bound.distance().min(distance));
    // A small camera volume instead of a centre ray: the near plane and shoulder
    // offset must not cross the corner of an obstacle either.
    for x in [-1.0, 0.0, 1.0] {
        for y in [-1.0, 0.0, 1.0] {
            let origin = focus + (right * x + up * y) * 0.16;
            let hit =
                obstacles
                    .dynamic
                    .query_camera(origin, direction, allowed.min(MAX_CAMERA_SWEEP_M));
            let limit = match hit {
                Ok(SurfaceQuery::Hit(hit)) => Some(hit.distance),
                Ok(SurfaceQuery::Blocked(hit)) => Some(hit.distance),
                _ => None,
            };
            if let Some(limit) = limit {
                allowed = allowed.min((limit - 0.18).max(0.0));
            }
        }
    }
    focus + direction * allowed
}
