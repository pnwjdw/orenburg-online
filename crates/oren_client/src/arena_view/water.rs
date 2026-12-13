//! Swimming uses the same head target as the animated body. The lens can
//! cross the surface after the swimmer does, especially on the chase boom.
use super::{FollowCamera, first_person::EyePresentationStep};
use crate::{replication::ClientWorld, sky_view::SkySurfaceClimate};
use bevy::{
    pbr::{DistanceFog, FogFalloff},
    prelude::*,
    render::view::ColorGrading,
};
use oren_characters::view::{CharacterViewFrame, swimming_eye};
use oren_shared::PlayerSnapshot;

pub(super) fn install(app: &mut App) {
    app.add_systems(PostUpdate, optics.after(EyePresentationStep));
}

fn smooth(amount: f32) -> f32 {
    let t = amount.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Shared by the sound filter and the image. No flicker from a head grazing
/// the water line. The crossing itself spans eighteen centimetres.
pub(crate) fn submersion(player: &PlayerSnapshot, camera_y: f32) -> f32 {
    player.water.map_or(0., |water| {
        smooth((water.surface_y - camera_y - 0.02) / 0.18)
    })
}

/// The head can reach forward outside an upright capsule. Start the regular
/// collision sweep on its axis and bound individual rig sway near the eyes.
pub(super) fn eyes(player: &PlayerSnapshot, measured: Option<Vec3>) -> Option<(Vec3, Vec3)> {
    let anchor = swimming_eye(player)?;
    let centre = Vec3::from_array(player.position);
    let half = (player.capsule_height * 0.5 - 0.10).max(0.);
    let inside = centre.with_y(anchor.y.clamp(centre.y - half, centre.y + half));
    let eyes = measured.filter(|p| p.is_finite()).map_or(anchor, |actual| {
        anchor + (actual - anchor).clamp_length_max(0.02)
    });
    Some((inside, eyes))
}

/// Set the vertical envelope before obstacle avoidance. Keep the requested
/// orbit radius when the riverbed or water line limits the pitch.
pub(super) fn orbit(
    player: &PlayerSnapshot,
    yaw: f32,
    pitch: f32,
    distance: f32,
) -> Option<(Vec3, Vec3)> {
    let water = player.water?;
    let eye = swimming_eye(player)?;
    let centre = Vec3::from_array(player.position);
    let focus = centre.lerp(eye, 0.42).with_y(eye.y - 0.12);
    let submerged = smooth((water.surface_y - eye.y + 0.06) / 0.32);
    let lift = 0.82 - 0.55 * submerged;
    let orbit = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
    let offset = orbit * Vec3::new(0.40, lift, 3.50).normalize() * distance;
    // At the surface, even a low orbit keeps the lens above the waves.
    // On descent the player's head draws the boom under, then full pitch
    // control resumes within the available water column.
    let bed = water.surface_y - water.depth_m + 0.26;
    let surface = (focus.y + offset.y).max(water.surface_y + 0.22);
    let below = (focus.y + offset.y).min(water.surface_y - 0.26).max(bed);
    let dy = (surface.lerp(below, submerged) - focus.y).clamp(-distance * 0.985, distance * 0.985);
    let horizontal = offset
        .with_y(0.0)
        .normalize_or(Quat::from_rotation_y(yaw) * Vec3::Z);
    let radius = (distance * distance - dy * dy).max(0.).sqrt();
    Some((focus, focus + horizontal * radius + Vec3::Y * dy))
}

/// Present on the view while the lens is underwater. Preserve the previous
/// grade, even for custom cameras that had no grading component at all.
#[derive(Component)]
pub(crate) struct Underwater {
    air_grade: Option<ColorGrading>,
    air_fog: DistanceFog,
}

fn treatment(
    air: &DistanceFog,
    original: Option<&ColorGrading>,
    amount: f32,
    depth: f32,
) -> (DistanceFog, ColorGrading) {
    let depth = depth.clamp(0., 12.);
    let daylight = air.color.to_linear().blue;
    let light = daylight * (-0.11 * depth).exp();
    let water_colour = Color::linear_rgb(0.035 * light, 0.27 * light, 0.28 * light);
    let mut fog = air.clone();
    fog.color = air.color.mix(&water_colour, amount);
    let air_density = match air.falloff {
        FogFalloff::ExponentialSquared { density } => density,
        _ => 0.,
    };
    let density = air_density.lerp(0.175 + depth * 0.012, amount);
    fog.falloff = FogFalloff::ExponentialSquared { density };
    let mut grade = original.cloned().unwrap_or_default();
    grade.global.temperature -= 0.046 * amount;
    grade.global.tint -= 0.018 * amount;
    grade.global.exposure -= (0.28 + depth * 0.09) * amount;
    grade.global.post_saturation *= 1. - 0.14 * amount;
    (fog, grade)
}

type Lens<'a> = (
    Entity,
    &'a Transform,
    &'a mut DistanceFog,
    Option<&'a mut ColorGrading>,
    Option<&'a Underwater>,
);

fn optics(
    mut commands: Commands,
    world: Res<ClientWorld>,
    players: Res<CharacterViewFrame>,
    sky: Option<Res<SkySurfaceClimate>>,
    mut cameras: Query<Lens<'_>, With<FollowCamera>>,
) {
    let player = world
        .identity
        .as_ref()
        .filter(|_| !world.free_camera)
        .and_then(|owner| players.0.iter().find(|p| p.identity.entity == owner.entity));
    for (entity, transform, mut fog, grade, wet) in &mut cameras {
        let y = transform.translation.y;
        let amount = player.map_or(0., |p| submersion(p, y));
        if amount <= 0. {
            if let Some(wet) = wet {
                let mut camera = commands.entity(entity);
                camera.remove::<Underwater>();
                if let Some(original) = &wet.air_grade {
                    camera.insert(original.clone());
                } else {
                    camera.remove::<ColorGrading>();
                }
                if sky.is_none() {
                    *fog = wet.air_fog.clone();
                }
            }
            continue;
        }
        let Some(water) = player.and_then(|p| p.water) else {
            continue;
        };
        // The sky writes a fresh air fog in Update, even while submerged.
        // The original fog covers scenes without a dynamic sky.
        let air = wet.filter(|_| sky.is_none()).map_or(&*fog, |w| &w.air_fog);
        let original = wet.map_or(grade.as_deref(), |w| w.air_grade.as_ref());
        let (haze, colour) = treatment(air, original, amount, water.surface_y - y);
        if wet.is_none() {
            commands.entity(entity).insert(Underwater {
                air_grade: original.cloned(),
                air_fog: air.clone(),
            });
        }
        *fog = haze;
        if let Some(mut current) = grade {
            *current = colour;
        } else {
            commands.entity(entity).insert(colour);
        }
    }
}
