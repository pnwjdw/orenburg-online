//! Presentation of server-owned objects. Only attached poses use interpolated
//! frames. Changing a support never creates a second copy of the object.
use crate::replication::{ClientWorld, VehicleFrame};
use bevy::{ecs::system::SystemParam, prelude::*};
use oren_characters::view::{
    ArmTarget, ArmTargets, CharacterSeatFrame, CharacterSurfaceStep, CharacterViewFrame,
    CharacterViewStep, CharacterVisual,
};
use oren_interact::{Kind, Object, Support};
use oren_shared::NetId;
use std::collections::BTreeMap;

mod geometry;
mod pose;

/// One visible mesh per immutable server object ID, including damaged shapes.
#[derive(Component)]
pub(crate) struct ObjectMesh(pub(crate) u32);

#[derive(Clone, Copy, PartialEq)]
struct Shape {
    kind: Kind,
    size: [f32; 3],
    broken: bool,
    locked: bool,
}

impl From<&Object> for Shape {
    fn from(item: &Object) -> Self {
        Self {
            kind: item.kind,
            size: item.size,
            broken: item.broken,
            locked: item.locked,
        }
    }
}

struct Instance {
    entity: Entity,
    shape: Shape,
    transform: Transform,
    mesh: Handle<Mesh>,
}

#[derive(Resource, Default)]
struct Scene {
    objects: BTreeMap<u32, Instance>,
    material: Option<Handle<StandardMaterial>>,
    arms: BTreeMap<NetId, ArmTarget>,
    seats: BTreeMap<NetId, Vec3>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<Scene>()
        .add_systems(
            Update,
            synchronize
                .after(CharacterSurfaceStep)
                .before(CharacterViewStep)
                .run_if(resource_exists::<ClientWorld>),
        )
        .add_systems(Update, sit_on_bench.after(CharacterViewStep));
}

#[derive(SystemParam)]
struct Presentation<'w> {
    world: Res<'w, ClientWorld>,
    characters: Res<'w, CharacterViewFrame>,
    vehicles: Res<'w, VehicleFrame>,
    arms: ResMut<'w, ArmTargets>,
    seats: ResMut<'w, CharacterSeatFrame>,
}

fn synchronize(
    mut commands: Commands,
    mut input: Presentation,
    mut scene: ResMut<Scene>,
    visible: Query<&ObjectMesh>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let items = if input.world.disconnected.is_none() {
        input.world.objects.as_slice()
    } else {
        &[]
    };
    if items.is_empty() && scene.objects.is_empty() {
        return;
    }
    // Drop only our own target. A different subsystem can have replaced it
    // since the previous frame. The bridge rebuilds CharacterSeatFrame each tick.
    for (id, last) in &scene.arms {
        if input.arms.0.get(id) == Some(last) {
            input.arms.0.remove(id);
        }
    }
    scene.arms.clear();
    scene.seats.clear();
    scene.objects.retain(|id, inst| {
        if !visible.get(inst.entity).is_ok_and(|mesh| mesh.0 == *id) {
            false
        } else if items.iter().any(|obj| obj.id == *id) {
            true
        } else {
            commands.entity(inst.entity).despawn();
            false
        }
    });
    for item in items {
        let transform = pose::location(item, &input.characters.0, &input.vehicles.0);
        match item.support {
            Support::Held { player } => {
                if let Some(id) = NetId::new(player) {
                    let target = pose::hands(item, &transform);
                    input.arms.0.insert(id, target);
                    scene.arms.insert(id, target);
                }
            }
            Support::Seated { player } => {
                if let Some(id) = NetId::new(player) {
                    input.seats.0.insert(id, transform.rotation);
                    scene.seats.insert(id, Vec3::from_array(item.seat()));
                }
            }
            Support::Bed { .. } | Support::Ground => {}
        }
        let shape = Shape::from(item);
        if let Some(inst) = scene.objects.get_mut(&item.id) {
            if inst.shape != shape {
                inst.shape = shape;
                inst.mesh = meshes.add(geometry::mesh(shape));
                commands
                    .entity(inst.entity)
                    .insert((Name::new(item.kind.name()), Mesh3d(inst.mesh.clone())));
            }
            if inst.transform != transform {
                inst.transform = transform;
                commands.entity(inst.entity).insert(transform);
            }
            continue;
        }
        let mesh = meshes.add(geometry::mesh(shape));
        let material = scene.material.get_or_insert_with(|| {
            materials.add(StandardMaterial {
                perceptual_roughness: 0.76,
                ..default()
            })
        });
        let entity = commands
            .spawn((
                ObjectMesh(item.id),
                Name::new(item.kind.name()),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                transform,
            ))
            .id();
        scene.objects.insert(
            item.id,
            Instance {
                entity,
                shape,
                transform,
                mesh,
            },
        );
    }
}

/// The seat anchor is the upper surface of the boards. The shared seating
/// pass aligns the active model's actual hip joint with this visual root.
#[derive(Component)]
struct OnBench;

fn sit_on_bench(
    mut commands: Commands,
    scene: Res<Scene>,
    actors: Option<Res<CharacterViewFrame>>,
    mut visuals: Query<(Entity, &CharacterVisual, &mut Transform, Has<OnBench>)>,
    mut models: Query<&mut Transform, Without<CharacterVisual>>,
) {
    for (entity, visual, mut root, seated) in &mut visuals {
        if let Some(&seat) = scene.seats.get(&visual.id()) {
            let height = actors
                .as_deref()
                .and_then(|frame| frame.0.iter().find(|p| p.identity.entity == visual.id()))
                .map_or(1.8, |p| p.standing_height);
            root.translation = pose::pelvis(seat, height);
            if !seated {
                commands.entity(entity).insert(OnBench);
            }
        } else if seated {
            // Walking restores the root and model height. A seated model can
            // also have a horizontal offset from its animated hip.
            if let Some(model) = visual.active_model()
                && let Ok(mut local) = models.get_mut(model)
            {
                local.translation.x = 0.;
                local.translation.z = 0.;
            }
            commands.entity(entity).remove::<OnBench>();
        }
    }
}
