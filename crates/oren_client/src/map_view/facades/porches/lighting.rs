//! A small pool follows the nearest warm porch fixtures. Parents own the lights.
use super::Lenses;
use crate::{arena_view::FollowCamera, map_view::facades::dusk_level, sky_view::SkySurfaceClimate};
use bevy::prelude::*;

const BUDGET: usize = 4;
const REACH: f32 = 44.0;
const LUMENS: f32 = 610.;

#[derive(Clone, Copy, Component, PartialEq, Eq)]
pub(in crate::map_view) struct Fixture(usize);

#[derive(Clone, Copy)]
struct Choice {
    root: Entity,
    local: Vec3,
    fixture: Fixture,
    distance: f32,
}

fn target(distance: f32, dusk: f32) -> f32 {
    LUMENS * dusk * ((REACH - distance) / 12.).clamp(0., 1.)
}

pub(in crate::map_view) fn illuminate(
    mut commands: Commands,
    time: Res<Time<Real>>,
    climate: Res<SkySurfaceClimate>,
    camera: Query<&Transform, With<FollowCamera>>,
    tiles: Query<(Entity, &Transform, &Lenses)>,
    mut live: Query<(Entity, &ChildOf, &Fixture, &mut PointLight)>,
) {
    let dusk = f32::from(dusk_level(climate.sun_elevation_degrees)) / 32.;
    let mut ranked = [None::<Choice>; BUDGET];
    if dusk > 0.
        && let Ok(view) = camera.single()
    {
        for (root, pose, lenses) in &tiles {
            let offset = pose.translation - view.translation;
            for (index, &local) in lenses.0.iter().enumerate() {
                let distance = (local + offset).length();
                if !distance.is_finite() || distance >= REACH {
                    continue;
                }
                let Some(i) = ranked
                    .iter()
                    .position(|old| old.is_none_or(|o| distance < o.distance))
                else {
                    continue;
                };
                ranked[i..].rotate_right(1);
                ranked[i] = Some(Choice {
                    root,
                    local,
                    fixture: Fixture(index),
                    distance,
                });
            }
        }
    }
    let step = time.delta_secs().min(0.1) * LUMENS * 3.;
    let mut count = 0;
    for (id, parent, fixture, mut light) in &mut live {
        let selected = ranked
            .iter_mut()
            .find(|c| c.is_some_and(|c| c.root == parent.parent() && c.fixture == *fixture))
            .and_then(Option::take);
        let goal = selected.map_or(0., |c| target(c.distance, dusk));
        let current = light.intensity;
        let next = current + (goal - current).clamp(-step, step);
        if goal == 0. && next <= 0.01 {
            commands.entity(id).despawn();
        } else {
            if current != next {
                light.intensity = next;
            }
            count += 1;
        }
    }
    for choice in ranked
        .into_iter()
        .flatten()
        .take(BUDGET.saturating_sub(count))
    {
        commands.spawn((
            Name::new("Свет подъезда"),
            PointLight {
                color: Color::srgb(1.0, 0.735, 0.458),
                intensity: step.min(target(choice.distance, dusk)),
                range: 5.7,
                radius: 0.105,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::from_translation(choice.local),
            choice.fixture,
            ChildOf(choice.root),
        ));
    }
}
