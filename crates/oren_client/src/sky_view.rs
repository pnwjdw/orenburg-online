//! Physically based daylight: an Earth atmosphere lit by the real sun, whose
//! position follows the authoritative simulation clock at Orenburg's latitude.
//! Exposure follows the light level like a real camera, so dusk and night look
//! dark instead of uniformly lit.

use bevy::{
    anti_alias::fxaa::Fxaa,
    camera::Exposure,
    core_pipeline::tonemapping::Tonemapping,
    ecs::system::SystemParam,
    light::{
        Atmosphere, AtmosphereEnvironmentMapLight, CascadeShadowConfigBuilder, SunDisk,
        atmosphere::ScatteringMedium, light_consts::lux,
    },
    pbr::{AtmosphereSettings, DistanceFog, FogFalloff, ScreenSpaceAmbientOcclusion},
    post_process::bloom::Bloom,
    prelude::*,
    render::view::Msaa,
};
use oren_shared::{
    AtmosphereSnapshot, ClimateFrame, ClimateSurfaces, SIMULATION_HZ, SurfaceSampleStamp,
};

use crate::replication::ClientWorld;

/// Orenburg city centre latitude in degrees.
const LATITUDE_DEGREES: f32 = 51.77;
/// Solar declination for optional legacy snapshots without an atmosphere.
const DECLINATION_DEGREES: f32 = 15.0;
/// Moonlight keeps nights readable without inventing a second sun.
const MOON_LUX: f32 = 1.2;
const NIGHT_BOUNCE: f32 = 1.5;
const CLEAR_VISIBILITY_M: f32 = 24_000.0;
const EXPOSURE_TIME_CONSTANT: f32 = 0.62;

/// The visible disk keeps Earth's angular size but a scaled radiance: the true
/// ~1.9e9 cd/m² overflows the Rgba16Float HDR target (max 65504) after exposure,
/// and Bloom then smears inf/NaN over the whole frame (black screen when the
/// camera faces the sun). It still saturates to a blinding white with glare.
pub(crate) const SUN_DISK: SunDisk = SunDisk {
    angular_size: SunDisk::EARTH.angular_size,
    intensity: 0.01,
};

/// Marker for the single sun/moon directional light.
#[derive(Component)]
pub(crate) struct SkyLight;

/// A matrix pair owns the current direction and illuminance of this light.
#[derive(Component)]
pub(crate) struct SkyInspectionHold;

/// Temporarily holds ambient light and the selected camera's sky-driven settings.
#[derive(Resource)]
pub(crate) struct SkyAmbientInspectionHold(pub(crate) Entity);

pub(crate) struct SkyViewPlugin;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, SystemSet)]
pub(crate) struct SkyVisualStep;

/// Surface layers held on the same presentation clock as sky and geometry.
#[derive(Default, Resource)]
pub(crate) struct SkySurfaceClimate {
    pub(crate) layers: ClimateSurfaces,
    pub(crate) sun_elevation_degrees: f32,
    pub(crate) rain: Option<Precipitation>,
    pub(crate) snow: Option<Precipitation>,
}

/// Liquid or frozen precipitation at the same presentation bracket as the city camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Precipitation {
    pub(crate) intensity: f32,
    pub(crate) wind_xz_mps: [f32; 2],
    pub(crate) time_seconds: f64,
}

impl Precipitation {
    fn sampled(frame: &ClimateFrame, stamp: SurfaceSampleStamp, intensity: f32) -> Option<Self> {
        let span = stamp.newer_tick.checked_sub(stamp.older_tick)?;
        (intensity > 0.0).then_some(Self {
            intensity,
            wind_xz_mps: frame.air.wind_xz_mps,
            time_seconds: (stamp.older_tick as f64 + span as f64 * stamp.alpha)
                / f64::from(SIMULATION_HZ),
        })
    }
}

impl Plugin for SkyViewPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(GlobalAmbientLight {
            // Neutral-warm: sunlit asphalt, concrete and brick reflect little blue.
            color: Color::srgb(0.86, 0.84, 0.80),
            brightness: bounce_for(-90.0),
            affects_lightmapped_meshes: true,
        })
        .init_resource::<SkySurfaceClimate>()
        .add_systems(Startup, spawn_sky)
        .add_systems(
            Update,
            drive_sun.after(crate::update_bridge).in_set(SkyVisualStep),
        );
    }
}

/// Components that make a gameplay camera see the physical sky.
///
/// Ambient occlusion darkens the sky and bounce light in folds, armpits, under
/// collars and hems and where a body meets the ground: without it the uniform
/// bounce light (about 5000 cd/m² at noon) lit every crease like an open
/// surface and clothes looked flat and pasted on. SSAO needs MSAA off; FXAA
/// smooths the edges instead.
pub(crate) fn camera_bundle() -> impl Bundle {
    (
        AtmosphereSettings::default(),
        AtmosphereEnvironmentMapLight::default(),
        Exposure { ev100: 13.0 },
        Tonemapping::AcesFitted,
        Bloom::NATURAL,
        Msaa::Off,
        ScreenSpaceAmbientOcclusion::default(),
        Fxaa::default(),
        distance_fog(CLEAR_VISIBILITY_M, 0.0, 1.0),
    )
}

fn spawn_sky(mut commands: Commands, mut media: ResMut<Assets<ScatteringMedium>>) {
    let medium = media.add(ScatteringMedium::earth(256, 256));
    commands.spawn(Atmosphere::earth(medium));
    commands.spawn((
        SkyLight,
        DirectionalLight {
            illuminance: lux::RAW_SUNLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        SUN_DISK,
        CascadeShadowConfigBuilder {
            num_cascades: 4,
            minimum_distance: 0.1,
            first_cascade_far_bound: 6.0,
            maximum_distance: 120.0,
            ..default()
        }
        .build(),
        Transform::from_translation(sun_direction(12.0)).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

/// Unit vector from the ground towards the sun (+X east, -Z north, +Y up).
pub(crate) fn sun_direction(hour: f32) -> Vec3 {
    let latitude = LATITUDE_DEGREES.to_radians();
    let declination = DECLINATION_DEGREES.to_radians();
    let hour_angle = ((hour - 12.0) * 15.0).to_radians();
    let elevation = (latitude.sin() * declination.sin()
        + latitude.cos() * declination.cos() * hour_angle.cos())
    .clamp(-1.0, 1.0)
    .asin();
    // Azimuth measured from north, clockwise (east = +90°).
    let cos_azimuth = ((declination.sin() - elevation.sin() * latitude.sin())
        / (elevation.cos() * latitude.cos()).max(1e-4))
    .clamp(-1.0, 1.0);
    let mut azimuth = cos_azimuth.acos();
    if hour_angle > 0.0 {
        azimuth = std::f32::consts::TAU - azimuth;
    }
    Vec3::new(
        elevation.cos() * azimuth.sin(),
        elevation.sin(),
        -elevation.cos() * azimuth.cos(),
    )
    .normalize()
}

/// Camera exposure (EV100) for a given sun elevation, like an auto-exposing eye.
pub(crate) fn exposure_for(elevation_degrees: f32) -> f32 {
    const KEYS: [(f32, f32); 6] = [
        (-90.0, 0.4),
        (-12.0, 0.4),
        (-4.0, 5.0),
        (2.0, 10.5),
        (15.0, 12.6),
        (90.0, 13.4),
    ];
    for pair in KEYS.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if elevation_degrees <= b.0 {
            let t = ((elevation_degrees - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
            return a.1 + (b.1 - a.1) * t;
        }
    }
    KEYS[KEYS.len() - 1].1
}

/// Approximate diffuse bounce (cd/m²) from the sun and illuminated sky.
pub(crate) fn bounce_for(elevation_degrees: f32) -> f32 {
    const SOLAR_BOUNCE: f32 = 5000.0;
    const DAYLIGHT_JOIN: f32 = 2.0;
    // Same Earth radius and molecular scale height as Bevy's atmosphere.
    const EARTH_RADIUS_M: f32 = 6_360_000.0;
    const RAYLEIGH_SCALE_M: f32 = 8_000.0;
    const ASTRONOMICAL_DUSK: f32 = -18.0;

    if elevation_degrees >= DAYLIGHT_JOIN {
        return NIGHT_BOUNCE + SOLAR_BOUNCE * elevation_degrees.to_radians().sin();
    }
    if elevation_degrees <= ASTRONOMICAL_DUSK {
        return NIGHT_BOUNCE;
    }
    // Match the existing daylight return at the first positive exposure key.
    let horizon_bounce = SOLAR_BOUNCE * DAYLIGHT_JOIN.to_radians().sin();
    let depression = (-elevation_degrees).max(0.0).to_radians();
    // Overhead air is sunlit above the Earth-shadow tangent, h = R(sec(d) - 1).
    let shadow_height =
        EARTH_RADIUS_M * (2.0 * (depression * 0.5).sin().powi(2)) / depression.cos();
    NIGHT_BOUNCE + horizon_bounce * (-shadow_height / RAYLEIGH_SCALE_M).exp()
}

struct Lighting {
    direction: Vec3,
    sun_elevation_degrees: f32,
    illuminance: f32,
    bounce: f32,
    exposure: f32,
    fog: DistanceFog,
}

impl Lighting {
    // At low winter sun a shaded yard receives diffuse light from the
    // overcast sky and the surrounding snow. Use the actual cover, including
    // after snowfall stops, without changing direct light or camera exposure.
    fn ground_bounce(&self, snow: f32) -> f32 {
        if !snow.is_finite() || snow <= 0. || self.sun_elevation_degrees <= 0. {
            return self.bounce;
        }
        let horizontal = self.sun_elevation_degrees.to_radians().sin();
        let diffuse = (lux::RAW_SUNLIGHT - self.illuminance).max(0.);
        let reflected = self.illuminance * 0.06 + diffuse * 0.30;
        self.bounce + (horizontal * reflected).min(9600.) * snow.min(1.).sqrt()
    }
}

fn scene_lighting(hour: f32, atmosphere: Option<AtmosphereSnapshot>) -> Lighting {
    let sun = atmosphere.map_or_else(
        || sun_direction(hour),
        |state| Vec3::from_array(state.sun_direction).normalize(),
    );
    let elevation = sun.y.asin().to_degrees();
    let (cloud, humidity, visibility) = atmosphere
        .map_or((0.0, 0.0, CLEAR_VISIBILITY_M), |state| {
            (state.cloud, state.humidity, state.visibility_m)
        });
    let (direction, clear_illuminance) = if elevation > -3.0 {
        (sun, lux::RAW_SUNLIGHT)
    } else {
        (
            Vec3::new(-sun.x, (-sun.y).max(0.35), -sun.z).normalize(),
            MOON_LUX,
        )
    };
    let attenuation = 1.0 - 0.80 * cloud * cloud;
    let day = ((elevation + 9.0) / 19.0).clamp(0.0, 1.0);
    Lighting {
        direction,
        sun_elevation_degrees: elevation,
        illuminance: clear_illuminance * attenuation,
        bounce: NIGHT_BOUNCE + (bounce_for(elevation) - NIGHT_BOUNCE) * (1.0 - 0.58 * cloud),
        exposure: exposure_for(elevation) + attenuation.log2() * day * 0.65,
        fog: distance_fog(visibility, humidity, day),
    }
}

/// Clear-day fog, the starting point the weather then moves.
pub(crate) fn clear_fog() -> DistanceFog {
    distance_fog(CLEAR_VISIBILITY_M, 0.0, 1.0)
}

fn distance_fog(visibility_m: f32, humidity: f32, day: f32) -> DistanceFog {
    let lightness = 0.038 + 0.61 * day;
    DistanceFog {
        color: Color::linear_rgb(
            lightness * (0.68 + 0.20 * humidity),
            lightness * (0.85 + 0.13 * humidity),
            lightness,
        ),
        directional_light_color: Color::NONE,
        directional_light_exponent: 1.0,
        falloff: FogFalloff::from_visibility_squared(visibility_m),
    }
}

fn adapt_exposure(current: f32, target: f32, elapsed_seconds: f32) -> f32 {
    let remaining = (-elapsed_seconds / EXPOSURE_TIME_CONSTANT).exp();
    target + (current - target) * remaining
}

type SceneCamera = (
    With<Camera3d>,
    Without<crate::vehicle_gallery::GalleryCamera>,
);

type MovingSkyLight = (With<SkyLight>, Without<SkyInspectionHold>);

#[derive(SystemParam)]
struct SkyRenderSettings<'w, 's> {
    ambient: ResMut<'w, GlobalAmbientLight>,
    cameras: Query<
        'w,
        's,
        (
            Entity,
            &'static mut Exposure,
            Option<&'static mut DistanceFog>,
        ),
        SceneCamera,
    >,
    inspection: Option<Res<'w, SkyAmbientInspectionHold>>,
}

fn drive_sun(
    mut world: ResMut<ClientWorld>,
    surfaces: Option<Res<oren_characters::view::CharacterSurfaceFrame>>,
    time: Res<Time<Real>>,
    mut surface_climate: ResMut<SkySurfaceClimate>,
    mut lights: Query<(&mut Transform, &mut DirectionalLight), MovingSkyLight>,
    settings: SkyRenderSettings,
) {
    let SkyRenderSettings {
        mut ambient,
        mut cameras,
        inspection,
    } = settings;
    let snapshot = world.snapshots.latest();
    let hour = snapshot
        .map(|snapshot| snapshot.time_hour)
        .filter(|hour| hour.is_finite())
        .unwrap_or(12.0);
    let stamp = surfaces.as_ref().and_then(|view| view.stamp);
    let fallback = snapshot.and_then(|state| state.atmosphere);
    let (weather, layers) = world.presented_climate(stamp);
    let presented = weather.as_ref().zip(stamp);
    let rain =
        presented.and_then(|(frame, stamp)| Precipitation::sampled(frame, stamp, frame.air.rain));
    let snow = presented
        .filter(|(frame, _)| frame.air.temperature_c < 1.0)
        .and_then(|(frame, stamp)| Precipitation::sampled(frame, stamp, frame.air.snow));
    if surface_climate.rain != rain {
        surface_climate.rain = rain;
    }
    if surface_climate.snow != snow {
        surface_climate.snow = snow;
    }
    if surface_climate.layers != layers {
        surface_climate.layers = layers;
    }
    let atmosphere = weather.map(|sample| sample.atmosphere).or(fallback);
    let lighting = scene_lighting(hour, atmosphere);
    if surface_climate.sun_elevation_degrees != lighting.sun_elevation_degrees {
        surface_climate.sun_elevation_degrees = lighting.sun_elevation_degrees;
    }
    for (mut transform, mut light) in &mut lights {
        let target =
            Transform::from_translation(lighting.direction).looking_at(Vec3::ZERO, Vec3::Y);
        if transform.rotation.angle_between(target.rotation) > 1e-4 {
            *transform = target;
        }
        if light.illuminance != lighting.illuminance {
            light.illuminance = lighting.illuminance;
        }
    }
    let bounce = lighting.ground_bounce(layers.ground.snow);
    if inspection.is_none() && (ambient.brightness - bounce).abs() > bounce * 0.01 {
        ambient.brightness = bounce;
    }
    for (camera, mut exposure, fog) in &mut cameras {
        if inspection.as_ref().is_some_and(|hold| hold.0 == camera) {
            continue;
        }
        if (exposure.ev100 - lighting.exposure).abs() > 1e-3 {
            exposure.ev100 = adapt_exposure(exposure.ev100, lighting.exposure, time.delta_secs());
        }
        if let Some(mut fog) = fog {
            *fog = lighting.fog.clone();
        }
    }
}
