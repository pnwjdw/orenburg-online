//! Apply a graphics profile to the real renderer: the gameplay camera's
//! components, the sun's shadows and the budget of cars with headlight beams.
//! Shared by the settings menu and the benchmark, so both use one path.

use crate::{arena_view::FollowCamera, sky_view::SkyLight};
use bevy::{
    anti_alias::{fxaa::Fxaa, taa::TemporalAntiAliasing},
    light::{CascadeShadowConfig, CascadeShadowConfigBuilder, DirectionalLightShadowMap},
    pbr::{DistanceFog, ScreenSpaceAmbientOcclusion},
    post_process::{bloom::Bloom, motion_blur::MotionBlur},
    prelude::*,
    render::view::Msaa,
};
use oren_client::settings::{Antialiasing, GraphicsProfile};

/// How many of the nearest cars get real headlight beams.
#[derive(Clone, Copy, Debug, Resource, PartialEq, Eq)]
pub(crate) struct LampBudget(pub(crate) usize);

impl Default for LampBudget {
    fn default() -> Self {
        Self(4)
    }
}

/// Bring one camera in line with the profile. `has_fog` says whether the
/// camera already carries weather fog, which is kept rather than reset.
pub(crate) fn apply_camera(
    camera: &mut EntityCommands,
    projection: &mut Projection,
    has_fog: bool,
    profile: &GraphicsProfile,
) {
    if let Projection::Perspective(perspective) = projection {
        perspective.far = profile.draw_distance_m;
    }
    camera.remove::<(
        Fxaa,
        TemporalAntiAliasing,
        ScreenSpaceAmbientOcclusion,
        Bloom,
        MotionBlur,
    )>();
    camera.insert(match profile.antialiasing {
        Antialiasing::Msaa4 => Msaa::Sample4,
        _ => Msaa::Off,
    });
    match profile.antialiasing {
        Antialiasing::Fxaa => {
            camera.insert(Fxaa::default());
        }
        Antialiasing::Taa => {
            camera.insert(TemporalAntiAliasing::default());
        }
        Antialiasing::Off | Antialiasing::Msaa4 => {}
    }
    if profile.effective_ssao() {
        camera.insert(ScreenSpaceAmbientOcclusion::default());
    }
    if profile.bloom {
        camera.insert(Bloom::NATURAL);
    }
    if profile.motion_blur {
        camera.insert(MotionBlur::default());
    }
    if !profile.fog {
        camera.remove::<DistanceFog>();
    } else if !has_fog {
        camera.insert(crate::sky_view::clear_fog());
    }
}

/// Sun shadows for the profile.
pub(crate) fn apply_sun(
    light: &mut DirectionalLight,
    cascades: &mut CascadeShadowConfig,
    profile: &GraphicsProfile,
) {
    light.shadow_maps_enabled = profile.shadows;
    *cascades = CascadeShadowConfigBuilder {
        num_cascades: profile.shadow_cascades,
        minimum_distance: 0.1,
        first_cascade_far_bound: 6.0_f32.min(profile.shadow_distance_m * 0.5),
        maximum_distance: profile.shadow_distance_m,
        ..default()
    }
    .build();
}

/// The cameras and sun the profile drives.
pub(crate) type Cameras<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Projection,
        Has<DistanceFog>,
        Ref<'static, FollowCamera>,
    ),
>;
/// The sky's sun.
pub(crate) type Suns<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut DirectionalLight,
        &'static mut CascadeShadowConfig,
        Ref<'static, SkyLight>,
    ),
>;

/// Apply a profile to every gameplay camera and the sun. With `only_new`,
/// only cameras and suns spawned since the last frame are touched.
pub(crate) fn apply_all(
    commands: &mut Commands,
    cameras: &mut Cameras,
    suns: &mut Suns,
    profile: &GraphicsProfile,
    only_new: bool,
) {
    for (entity, mut projection, has_fog, marker) in cameras.iter_mut() {
        if only_new && !marker.is_added() {
            continue;
        }
        apply_camera(
            &mut commands.entity(entity),
            &mut projection,
            has_fog,
            profile,
        );
    }
    for (mut light, mut cascades, marker) in suns.iter_mut() {
        if only_new && !marker.is_added() {
            continue;
        }
        apply_sun(&mut light, &mut cascades, profile);
    }
    if !only_new {
        commands.insert_resource(DirectionalLightShadowMap {
            size: profile.shadow_map_size,
        });
        commands.insert_resource(LampBudget(usize::from(profile.headlight_cars)));
    }
}
