//! At most two local shadowed cones. This is surface illumination, not fog beams.
use super::{Origin, POLE_HEIGHT_M, Site, WaveBand, approach, frame_delta};
use crate::{arena_view::FollowCamera, map_view::MapView};
use bevy::prelude::*;

const MAX_LIGHTS: usize = 2;
const SELECT_RADIUS_M: f32 = 48.0;
const FADE_RADIUS_M: f32 = 40.0;
const LIGHT_RANGE_M: f32 = 24.0;
const LIGHT_LUMENS: f32 = 4_000.0;
const SLOT_RATE_PER_SECOND: f32 = 2.0;

#[derive(Component)]
pub(in crate::map_view) struct StreetLight {
    weight: f32,
}

#[derive(Clone, Copy)]
struct Candidate {
    root: Entity,
    base: Vec3,
    origin: Origin,
    distance: f32,
    level: f32,
}

impl Candidate {
    fn compare(&self, other: &Self) -> std::cmp::Ordering {
        self.distance
            .total_cmp(&other.distance)
            .then_with(|| self.base.x.total_cmp(&other.base.x))
            .then_with(|| self.base.y.total_cmp(&other.base.y))
            .then_with(|| self.base.z.total_cmp(&other.base.z))
            .then_with(|| self.origin.cmp(&other.origin))
    }

    fn target(self) -> f32 {
        let distance_fade =
            ((SELECT_RADIUS_M - self.distance) / (SELECT_RADIUS_M - FADE_RADIUS_M)).clamp(0.0, 1.0);
        self.level * distance_fade
    }
}

// The owned Site roots are unparented and already contain their world origin.
// Keep only two candidates while scanning: the budget has bounded working space.
fn select(camera: Option<Vec3>, roots: impl Iterator<Item = Candidate>) -> Vec<Candidate> {
    let Some(camera) = camera.filter(|point| point.is_finite()) else {
        return Vec::new();
    };
    let mut selected = Vec::<Candidate>::with_capacity(MAX_LIGHTS);
    for mut candidate in roots {
        if !candidate.base.is_finite() || candidate.level <= 0.0 {
            continue;
        }
        candidate.distance =
            Vec2::new(candidate.base.x - camera.x, candidate.base.z - camera.z).length();
        if !candidate.distance.is_finite() || candidate.distance >= SELECT_RADIUS_M {
            continue;
        }
        let index = selected.partition_point(|old| old.compare(&candidate).is_lt());
        if index < MAX_LIGHTS {
            if selected.len() == MAX_LIGHTS {
                selected.pop();
            }
            selected.insert(index, candidate);
        }
    }
    selected
}

pub(in crate::map_view) fn update(
    mut commands: Commands,
    view: NonSend<MapView>,
    time: Res<Time<Real>>,
    camera: Query<&Transform, With<FollowCamera>>,
    roots: Query<(Entity, &Site, &WaveBand, &Transform), Without<ChildOf>>,
    mut lights: Query<(Entity, &ChildOf, &mut SpotLight, &mut StreetLight)>,
) {
    // Run after MapVisualStep with Bevy's deferred-command synchronization:
    // retired roots/children are gone before this query and newly published
    // Site roots are eligible. No slot survives separately in a resource.
    let selected = select(
        camera.single().ok().map(|camera| camera.translation),
        roots.iter().map(|(root, site, band, transform)| Candidate {
            root,
            base: transform.translation,
            origin: site.origin,
            distance: 0.0,
            level: view.lamps.levels[band.0],
        }),
    );
    let step = SLOT_RATE_PER_SECOND * frame_delta(time.delta_secs());
    let mut occupied = Vec::with_capacity(MAX_LIGHTS);
    for (entity, parent, mut light, mut state) in &mut lights {
        let root = parent.parent();
        let target = selected
            .iter()
            .find(|candidate| candidate.root == root)
            .map_or(0.0, |candidate| candidate.target());
        let weight = approach(state.weight, target, step);
        if weight != state.weight {
            state.weight = weight;
        }
        if state.weight == 0.0 && target == 0.0 {
            commands.entity(entity).despawn();
            continue;
        }
        let intensity = LIGHT_LUMENS * state.weight;
        let shadows = state.weight > 0.0;
        if light.intensity != intensity {
            light.intensity = intensity;
        }
        if light.shadow_maps_enabled != shadows {
            light.shadow_maps_enabled = shadows;
        }
        occupied.push(root);
    }
    // Fade outgoing slots before replacement. Count the commands queued here,
    // rather than assuming the query can see newly spawned deferred entities.
    for candidate in selected {
        if occupied.len() >= MAX_LIGHTS {
            break;
        }
        if occupied.contains(&candidate.root) {
            continue;
        }
        commands.spawn((
            Name::new("Локальный свет уличного фонаря"),
            ChildOf(candidate.root),
            StreetLight { weight: 0.0 },
            SpotLight {
                color: Color::srgb(1.0, 0.78, 0.55),
                intensity: 0.0,
                range: LIGHT_RANGE_M,
                radius: 0.025,
                inner_angle: 50.0_f32.to_radians(),
                outer_angle: 75.0_f32.to_radians(),
                shadow_maps_enabled: false,
                shadow_map_near_z: 0.05,
                ..default()
            },
            // Offset within the actual lens, outside the 0.12 m pole, and
            // below both lens and housing. The emitter is not inside steel.
            Transform::from_xyz(0.11, POLE_HEIGHT_M - 0.12, 0.0).looking_to(Vec3::NEG_Y, Vec3::Z),
        ));
        occupied.push(candidate.root);
    }
}
