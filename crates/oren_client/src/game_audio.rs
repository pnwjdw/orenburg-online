//! Gameplay routing for actual visible foot contacts in the arena and streamed city.

mod engines;
mod feedback;
mod output;
mod pipe;
mod water;

use crate::snow_tracks::footsteps::{self, Footsteps};
use crate::{arena_view::FollowCamera, replication::ClientWorld, settings_ui::SettingsRuntime};
use bevy::prelude::*;
use oren_audio::{ContactFrame, ContactSequence, ContactSource, FootfallBank, Listener, Surface};
use oren_characters::view::{
    CharacterMotionEvents, CharacterSeatFrame, CharacterViewFrame, CharacterVisual, FootPlant,
    SurfaceScene,
};
use oren_client::settings::AudioSettings;
use oren_shared::{ClimateSurfaces, MotionChange, NetId, PlayerSnapshot, skins::SkinId};
use oren_sim::vehicle_chassis::SurfaceDefinitions;
use pipe::AudioPipe;
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const FOOTFALL_DATA: &str = include_str!("../../../data/audio/footsteps.ron");

pub(crate) struct GameAudioPlugin {
    pub root: PathBuf,
}

#[derive(Resource)]
struct AudioRoot(PathBuf);

#[derive(Resource)]
struct GameAudio {
    surfaces: BTreeMap<String, Surface>,
    sequence: BTreeMap<NetId, (SkinId, ContactSequence)>,
    pipe: AudioPipe,
    levels: Option<AudioSettings>,
    initial_wetness: f32,
}

impl Plugin for GameAudioPlugin {
    fn build(&self, app: &mut App) {
        water::install(app);
        app.insert_resource(AudioRoot(self.root.clone()))
            .add_systems(Startup, initialize)
            .add_systems(Update, sync_levels)
            .add_systems(PostUpdate, engines::publish)
            .add_systems(PostUpdate, feedback::publish.after(produce))
            .init_resource::<Footsteps>()
            .add_systems(
                PostUpdate,
                (footsteps::sample, produce)
                    .chain()
                    .after(TransformSystems::Propagate),
            )
            .init_resource::<WeaponSoundQueue>()
            .init_resource::<AcousticSpace>()
            .add_systems(PostUpdate, publish_outdoors.after(listen_space))
            .add_systems(
                PostUpdate,
                listen_space
                    .after(TransformSystems::Propagate)
                    .before(weapon_sounds),
            )
            .add_systems(PostUpdate, weapon_sounds.after(TransformSystems::Propagate));
    }
}

fn initialize(mut commands: Commands, root: Res<AudioRoot>) {
    let bank = read_text(&root.0.join("data/audio/footsteps.ron"), 32 * 1024)
        .ok()
        .and_then(|source| FootfallBank::from_ron(&source).ok())
        .or_else(|| FootfallBank::from_ron(FOOTFALL_DATA).ok());
    let surfaces = read_text(&root.0.join("data/surfaces.ron"), 1024 * 1024)
        .ok()
        .and_then(|source| SurfaceDefinitions::from_ron(&source).ok())
        .or_else(|| SurfaceDefinitions::bundled().ok());
    let (Some(bank), Some(surfaces)) = (bank, surfaces) else {
        tracing::warn!("Банк поверхностей для звука шагов недоступен");
        return;
    };
    let initial_wetness = surfaces.initial_wetness as f32;
    match AudioPipe::start(bank) {
        Ok(pipe) => {
            if let Some(engines) = engines::initialize(&root.0) {
                commands.insert_resource(engines);
            }
            commands.insert_resource(GameAudio {
                surfaces: surface_names(surfaces),
                sequence: BTreeMap::new(),
                pipe,
                levels: None,
                initial_wetness,
            });
        }
        Err(error) => tracing::warn!("Микшер игры не запустился: {error}"),
    }
}

fn read_text(path: &Path, limit: usize) -> std::io::Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "audio data too large",
        ));
    }
    Ok(text)
}

fn surface_names(value: SurfaceDefinitions) -> BTreeMap<String, Surface> {
    value
        .arena_bindings
        .into_iter()
        .filter_map(|binding| {
            let group = match binding.profile.as_str() {
                "asphalt" => Surface::Asphalt,
                "tile" => Surface::Tile,
                "dirt" => Surface::Dirt,
                "gravel" => Surface::Gravel,
                "grass" => Surface::Grass,
                "sand" => Surface::Sand,
                "mud" => Surface::Mud,
                "concrete" => Surface::Concrete,
                "metal" => Surface::Metal,
                "snow" => Surface::Snow,
                "ice" => Surface::Ice,
                "water" => Surface::Water,
                _ => return None,
            };
            Some((binding.name, group))
        })
        .collect()
}

fn landing(player: &PlayerSnapshot, motion: &CharacterMotionEvents) -> Option<(u64, f32)> {
    player
        .motion
        .into_iter()
        .chain(
            motion
                .events
                .iter()
                .filter(|(id, _)| *id == player.identity.entity)
                .map(|(_, event)| *event),
        )
        .max_by_key(|event| event.serial)
        .filter(|event| (event.tick..=event.tick.saturating_add(12)).contains(&motion.tick))
        .and_then(|event| match event.change {
            MotionChange::Landed {
                impact_speed_mps, ..
            } => Some((event.serial, impact_speed_mps)),
            MotionChange::Takeoff { .. } => None,
        })
}

fn sync_levels(settings: Res<SettingsRuntime>, audio: Option<ResMut<GameAudio>>) {
    let Some(mut audio) = audio else {
        return;
    };
    let current = settings.current().audio;
    if audio.levels != Some(current) && audio.pipe.levels(current) {
        audio.levels = Some(current);
    }
}

fn contact_layers(
    surface: Surface,
    climate: Option<ClimateSurfaces>,
) -> Option<oren_shared::ClimateSurfaceLayers> {
    let climate = climate?;
    Some(match surface {
        Surface::Asphalt => climate.asphalt,
        Surface::Tile | Surface::Concrete => climate.paving,
        Surface::Dirt | Surface::Gravel | Surface::Grass | Surface::Sand | Surface::Mud => {
            climate.ground
        }
        Surface::Metal => climate.metal,
        Surface::Snow | Surface::Ice | Surface::Water => return None,
    })
}

fn contact_wetness(surface: Surface, climate: Option<ClimateSurfaces>, initial: f32) -> f32 {
    contact_layers(surface, climate).map_or(initial, |layers| layers.film.max(layers.puddle))
}

fn contact_cover(surface: Surface, climate: Option<ClimateSurfaces>) -> Surface {
    let Some(layers) = contact_layers(surface, climate) else {
        return surface;
    };
    if layers.snow >= 0.25 {
        Surface::Snow
    } else if layers.ice >= 0.45 {
        Surface::Ice
    } else if surface == Surface::Dirt && layers.film.max(layers.puddle) >= 0.65 {
        Surface::Mud
    } else {
        surface
    }
}

fn produce(
    audio: Option<ResMut<GameAudio>>,
    (world, scene, footsteps): (Res<ClientWorld>, Res<SurfaceScene>, Res<Footsteps>),
    characters: Res<CharacterViewFrame>,
    seated: Res<CharacterSeatFrame>,
    motions: Res<CharacterMotionEvents>,
    camera: Query<&GlobalTransform, With<FollowCamera>>,
    players: Query<(&CharacterVisual, Option<&FootPlant>)>,
) {
    let Some(mut audio) = audio else {
        return;
    };
    if let Ok(camera) = camera.single() {
        audio.pipe.listener(Listener {
            position: camera.translation().to_array(),
            right: (camera.rotation() * Vec3::X).to_array(),
        });
    }
    audio.sequence.retain(|player, _| {
        characters
            .0
            .iter()
            .any(|snapshot| snapshot.identity.entity == *player)
    });
    let climate = world.presented_climate_layers();
    for (visual, feet) in &players {
        let id = visual.id();
        let Some(skin) = visual.visible_skin() else {
            continue;
        };
        let Some(player) = characters
            .0
            .iter()
            .find(|snapshot| snapshot.identity.entity == id)
        else {
            continue;
        };
        let measured = footsteps.reading(id);
        let support = if let Some((point, body)) = player
            .ground_support
            .and_then(|s| Some((s.point, s.surface?)))
        {
            scene
                .surface(body.key)
                .and_then(|shape| audio.surfaces.get(&shape.data_name))
                .map(|&surface| (point, surface))
        } else {
            measured.and_then(|reading| Some((reading.anchor, reading.floor?)))
        };
        let grounded = player.grounded
            && player.water.is_none()
            && player.health > 0.0
            && !seated.0.contains_key(&id)
            && !world
                .objects
                .iter()
                .any(|object| object.occupied_by(id.get()));
        let contact = ContactFrame {
            supported: grounded && support.is_some(),
            speed_mps: Vec3::from_array(player.velocity).xz().length(),
            soles: measured
                .map(|reading| reading.weights)
                .or_else(|| {
                    feet.map(|plant| {
                        plant.contacts().map(|contact| {
                            (!contact.reach_limited).then_some(contact.source_weight)
                        })
                    })
                })
                .unwrap_or_default(),
            landing: landing(player, &motions),
        };
        let sequence = audio
            .sequence
            .entry(id)
            .or_insert_with(|| (skin, ContactSequence::default()));
        if sequence.0 != skin {
            *sequence = (skin, ContactSequence::default());
        }
        let sounds = sequence.1.update(contact);
        let Some((point, surface)) = support else {
            continue;
        };
        for sound in sounds.into_iter().flatten() {
            let (position, material) = match sound.source {
                ContactSource::Left | ContactSource::Right => {
                    let side = usize::from(sound.source == ContactSource::Right);
                    if let Some(reading) = measured {
                        (
                            reading.positions[side],
                            reading.surfaces[side].unwrap_or(surface),
                        )
                    } else if let Some(plant) = feet {
                        (plant.contacts()[side].corrected_ball_world, surface)
                    } else {
                        continue;
                    }
                }
                ContactSource::Landing => (point, surface),
            };
            let wetness = contact_wetness(material, climate, audio.initial_wetness);
            audio
                .pipe
                .contact(sound, position, contact_cover(material, climate), wetness);
        }
    }
}

/// Route authoritative weapon cues to the mixer; own mechanical sounds play at
/// the listener.
fn weapon_sounds(
    audio: Option<Res<GameAudio>>,
    mut world: ResMut<ClientWorld>,
    mut queue: ResMut<WeaponSoundQueue>,
    space: Res<AcousticSpace>,
    camera: Query<&GlobalTransform, With<FollowCamera>>,
) {
    let listener = camera.single().map(GlobalTransform::translation).ok();
    let cues: Vec<_> = world.weapons.sounds.drain(..).collect();
    let Some(audio) = audio else {
        queue.pending.clear();
        return;
    };
    let now = std::time::Instant::now();
    for cue in &cues {
        if cue.ray.is_some() {
            queue.last_shot = Some(now);
        }
        for (delay, sound, position) in plan_cue(cue, listener, Some(*space)) {
            if queue.pending.len() < MAX_DELAYED_SOUNDS {
                queue.pending.push((
                    now + std::time::Duration::from_secs_f32(delay),
                    sound,
                    position,
                ));
            }
        }
    }
    let due: Vec<_> = queue
        .pending
        .iter()
        .filter(|(at, ..)| *at <= now)
        .map(|(_, sound, position)| (*sound, *position))
        .collect();
    queue.pending.retain(|(at, ..)| *at > now);
    for (sound, position) in due {
        audio.pipe.weapon(sound, position);
    }
    // Surroundings duck under gunfire and come back after a short pause.
    let duck = if queue
        .last_shot
        .is_some_and(|at| now.saturating_duration_since(at).as_secs_f32() < DUCK_SECONDS)
    {
        DUCK_LEVEL
    } else {
        1.0
    };
    if queue.duck != Some(duck) && audio.pipe.duck(duck) {
        queue.duck = Some(duck);
    }
}

/// Weapon sounds waiting for their moment (speed of sound, mechanics).
#[derive(Default, Resource)]
struct WeaponSoundQueue {
    pending: Vec<(std::time::Instant, oren_audio::WeaponCue, [f32; 3])>,
    last_shot: Option<std::time::Instant>,
    duck: Option<f32>,
}

const MAX_DELAYED_SOUNDS: usize = 64;
/// Speed of sound, m/s.
const SPEED_OF_SOUND: f32 = 340.0;
/// Beyond this distance a shot is heard as the distant muffled variant.
const DISTANT_SHOT_M: f32 = 80.0;
/// A bullet passing closer than this to the listener whizzes.
const WHIZ_RADIUS_M: f32 = 3.0;
const DUCK_LEVEL: f32 = 0.45;
const DUCK_SECONDS: f32 = 0.8;

/// How enclosed the listener is: share of horizontal rays that meet a wall
/// within `ACOUSTIC_REACH_M`, their mean distance, and a roof overhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Resource)]
pub(crate) struct AcousticSpace {
    pub(crate) enclosure: f32,
    pub(crate) mean_distance: f32,
    pub(crate) roof: bool,
    surroundings: crate::map_view::Soundscape,
    measured_at: Option<f32>,
}

const ACOUSTIC_REACH_M: f32 = 40.0;
const ACOUSTIC_RAYS: usize = 8;

impl AcousticSpace {
    /// Summarize ray results (distance to the first wall per direction, and to
    /// a surface overhead).
    pub(crate) fn from_rays(horizontal: &[Option<f32>], overhead: Option<f32>) -> Self {
        let (sum, hits) = horizontal
            .iter()
            .flatten()
            .fold((0., 0usize), |(sum, n), &m| (sum + m, n + 1));
        let enclosure = if horizontal.is_empty() {
            0.0
        } else {
            hits as f32 / horizontal.len() as f32
        };
        Self {
            enclosure,
            mean_distance: if hits == 0 {
                ACOUSTIC_REACH_M
            } else {
                sum / hits as f32
            },
            roof: overhead.is_some_and(|height| height < 12.0),
            surroundings: Default::default(),
            measured_at: None,
        }
    }
}

/// Measure the space around the listener four times a second against the
/// same obstacles the camera uses (dynamic surfaces and the streamed city).
fn listen_space(
    time: Res<Time>,
    mut space: ResMut<AcousticSpace>,
    camera: Query<&GlobalTransform, With<FollowCamera>>,
    positions: Query<&GlobalTransform>,
    dynamic: Res<SurfaceScene>,
    city: crate::map_view::MapCameraQuery,
) {
    let now = time.elapsed_secs();
    if space.measured_at.is_some_and(|at| now - at < 0.25) {
        return;
    }
    let Ok(camera) = camera.single() else {
        return;
    };
    let origin = camera.translation();
    let first_hit = |direction: Vec3| -> Option<f32> {
        let to = origin + direction * ACOUSTIC_REACH_M;
        let near = city.clip(origin, to).map(|bound| bound.distance());
        let body = match dynamic.query_camera(origin, direction, ACOUSTIC_REACH_M) {
            Ok(oren_characters::view::SurfaceQuery::Hit(hit)) => Some(hit.distance),
            Ok(oren_characters::view::SurfaceQuery::Blocked(hit)) => Some(hit.distance),
            _ => None,
        };
        near.into_iter().chain(body).reduce(f32::min)
    };
    let horizontal: [Option<f32>; ACOUSTIC_RAYS] = std::array::from_fn(|index| {
        let angle = index as f32 / ACOUSTIC_RAYS as f32 * std::f32::consts::TAU;
        first_hit(Vec3::new(angle.cos(), 0.0, angle.sin()))
    });
    *space = AcousticSpace {
        measured_at: Some(now),
        surroundings: city.soundscape(origin, camera.rotation() * Vec3::X, &positions),
        ..AcousticSpace::from_rays(&horizontal, first_hit(Vec3::Y))
    };
}

fn publish_outdoors(
    audio: Option<Res<GameAudio>>,
    world: Res<ClientWorld>,
    space: Res<AcousticSpace>,
    mut last: Local<Option<f32>>,
) {
    if space.measured_at.is_none() || space.measured_at == *last {
        return;
    }
    let (Some(audio), Some(server)) = (audio, world.snapshots.latest()) else {
        return;
    };
    let Some(weather) = world.raw_climate_at_tick(server.tick) else {
        return;
    };
    let [x, z] = weather.air.wind_xz_mps;
    let daylight = ((weather.atmosphere.sun_direction[1] + 0.08) / 0.34).clamp(0., 1.);
    let mut scene = space.surroundings;
    scene.birds[0] *=
        ((weather.air.temperature_c + 15.) / 20.).clamp(0., 1.) * (1. - weather.air.snow);
    if let Some(frame) = oren_audio::AmbienceFrame::from_weather(
        weather.air.rain,
        x.hypot(z),
        space.enclosure,
        space.mean_distance,
        space.roof,
    )
    .and_then(|frame| frame.with_surroundings(daylight, scene.city, scene.water, scene.birds))
        && audio.pipe.ambience(frame)
    {
        *last = space.measured_at;
    }
}

/// Turn one cue into timed sounds for a listener: shots arrive at the speed
/// of sound and far ones are muffled; another shooter's bullet passing close
/// adds a whiz when it flies by. Returns (delay s, sound, position).
pub(crate) fn plan_cue(
    cue: &crate::weapon_view::SoundCue,
    listener: Option<Vec3>,
    space: Option<AcousticSpace>,
) -> Vec<(f32, oren_audio::WeaponCue, [f32; 3])> {
    let Some(position) = cue.position.or(listener.map(|point| point.to_array())) else {
        return Vec::new();
    };
    let mut sounds = Vec::new();
    let mut sound = cue.cue;
    let mut delay = cue.delay;
    if let (Some(listener), Some(at)) = (listener, cue.position) {
        let distance = listener.distance(Vec3::from_array(at));
        delay += distance / SPEED_OF_SOUND;
        if cue.ray.is_some() && distance > DISTANT_SHOT_M {
            sound = oren_audio::WeaponCue::DistantShot;
        }
        if let Some((direction, speed)) = cue.ray
            && !cue.own
            && speed > 0.0
        {
            let direction = Vec3::from_array(direction).normalize_or_zero();
            let along = (listener - Vec3::from_array(at)).dot(direction);
            let closest = Vec3::from_array(at) + direction * along;
            if along > 2.0 && closest.distance(listener) < WHIZ_RADIUS_M {
                sounds.push((
                    cue.delay + along / speed,
                    oren_audio::WeaponCue::Whiz,
                    closest.to_array(),
                ));
            }
        }
    }
    // Walls send a shot back: a yard answers soon and twice, an open street
    // faintly, a roof overhead (bridge, arch) with a long second tail.
    if cue.ray.is_some()
        && let Some(space) = space
        && (space.enclosure >= 0.25 || space.roof)
    {
        let bounce = 2.0 * space.mean_distance / SPEED_OF_SOUND;
        sounds.push((delay + bounce, oren_audio::WeaponCue::Echo, position));
        if space.enclosure >= 0.6 || space.roof {
            sounds.push((delay + bounce * 1.7, oren_audio::WeaponCue::Echo, position));
        }
    }
    sounds.push((delay, sound, position));
    sounds
}
