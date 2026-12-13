//! `--showcase`: every skin in turn, in a static pose (animation time frozen),
//! the camera orbiting once around each, with the number of unique animations
//! integrated in the project on screen; then the character in motion, driven
//! by real key presses: walking and running backwards, strafing, crouching,
//! running, sprinting and jumping, filmed from the side. Used for the
//! presentation video (`--showcase --record <file.mp4>`).

use crate::{bridge::EmbeddedBridge, replication::ClientWorld};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::window::PrimaryWindow;
use bevy_input::{
    ButtonState,
    keyboard::{Key, KeyCode, KeyboardInput, NativeKey},
};
use dear_imgui_rs::{Condition, Ui, WindowFlags};
use oren_characters::view::CharacterVisual;
use std::{collections::BTreeSet, path::PathBuf, time::Instant};

/// Seconds the camera takes for one turn around a skin.
const TURN_SECONDS: f32 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Warmup,
    Request,
    Wait,
    Turn,
    /// The character in motion: one entry of `MOTION` after another.
    Motion,
    Done,
}

/// The motion part: caption, held keys, seconds. The route starts backwards
/// (+Z is open arena) and comes back forwards.
const MOTION: &[(&str, &[KeyCode], f32)] = &[
    ("Стоит на месте", &[], 1.5),
    ("Ходьба спиной", &[KeyCode::KeyS, KeyCode::AltLeft], 3.5),
    ("Бег спиной", &[KeyCode::KeyS], 2.5),
    ("Шаг вбок влево", &[KeyCode::KeyA, KeyCode::AltLeft], 2.5),
    ("Шаг вбок вправо", &[KeyCode::KeyD, KeyCode::AltLeft], 2.5),
    ("Бег вбок", &[KeyCode::KeyA], 2.0),
    ("Шаг в приседе", &[KeyCode::KeyC, KeyCode::KeyS], 2.5),
    ("Остановка", &[], 1.5),
    ("Прыжок на месте", &[KeyCode::Space], 2.0),
    ("Ходьба вперёд", &[KeyCode::KeyW, KeyCode::AltLeft], 2.5),
    ("Бег", &[KeyCode::KeyW], 2.5),
    ("Спринт", &[KeyCode::KeyW, KeyCode::ShiftLeft], 1.5),
    ("Прыжок на бегу", &[KeyCode::KeyW, KeyCode::Space], 1.5),
    ("Остановка", &[], 2.0),
];

/// Every key the motion part may hold.
const KEYS: [KeyCode; 8] = [
    KeyCode::KeyW,
    KeyCode::KeyA,
    KeyCode::KeyS,
    KeyCode::KeyD,
    KeyCode::AltLeft,
    KeyCode::ShiftLeft,
    KeyCode::KeyC,
    KeyCode::Space,
];

/// Showcase progress, read by the overlay.
#[derive(Resource)]
pub(crate) struct Showcase {
    stage: Stage,
    index: usize,
    since: Instant,
    request: Option<u64>,
    /// Unique integrated animations (distinct prepared bank and clip).
    pub animations: usize,
    skins: Vec<(u16, String)>,
    /// Current entry of `MOTION` and the keys held now.
    motion: usize,
    held: Vec<KeyCode>,
    /// Close-up review (`OREN_SHOWCASE_CLOSE=<folder>`): every skin goes
    /// through the motion part with the camera circling its torso at arm's
    /// length, and a PNG is saved every `CLOSE_SHOT_SECONDS`.
    close: Option<PathBuf>,
    shots: usize,
    last_shot: Option<Instant>,
    frames: u32,
    frames_since: Instant,
    orbit: Option<Instant>,
}

/// Seconds between close-up review shots.
const CLOSE_SHOT_SECONDS: f32 = 0.4;

impl Showcase {
    pub fn draw(&self, ui: &Ui) {
        if self.stage == Stage::Warmup {
            return;
        }
        let [width, _] = ui.io().display_size();
        ui.window("###showcase")
            .position([width * 0.5 - 260.0, 20.0], Condition::Always)
            .size([520.0, 120.0], Condition::Always)
            .flags(
                WindowFlags::NO_TITLE_BAR
                    | WindowFlags::NO_MOVE
                    | WindowFlags::NO_RESIZE
                    | WindowFlags::NO_INPUTS,
            )
            .build(|| {
                ui.text(format!("{} — все готовые скины", oren_shared::GAME_TITLE));
                ui.text(format!(
                    "Уникальных анимаций в проекте: {}",
                    self.animations
                ));
                if self.stage == Stage::Motion {
                    if let Some((caption, _, _)) = MOTION.get(self.motion) {
                        ui.text(format!("В движении: {caption}"));
                    }
                } else if let Some((id, name)) = self.skins.get(self.index) {
                    ui.text(format!(
                        "Скин {} из {}: №{id} — {name}",
                        self.index + 1,
                        self.skins.len()
                    ));
                }
            });
    }
}

fn drive(world: &mut World) {
    let Some(mut showcase) = world.remove_resource::<Showcase>() else {
        return;
    };
    // Rendered frames per second (a video needs 60 to hold 30, see PERF-002).
    showcase.frames += 1;
    if showcase.frames_since.elapsed().as_secs_f32() >= 1.0 {
        info!(
            "Showcase: {} кадр/с, стадия {:?}, скин {}",
            showcase.frames, showcase.stage, showcase.index
        );
        showcase.frames = 0;
        showcase.frames_since = Instant::now();
    }
    let outcome = step(world, &mut showcase);
    if let Err(error) = outcome {
        error!("Showcase: {error}");
        world.write_message(AppExit::error());
        showcase.stage = Stage::Done;
    }
    world.insert_resource(showcase);
}

fn step(world: &mut World, showcase: &mut Showcase) -> Result<(), String> {
    if showcase.stage == Stage::Done {
        return Ok(());
    }
    if showcase.since.elapsed().as_secs() > 240
        && !matches!(showcase.stage, Stage::Turn | Stage::Motion)
    {
        return Err(format!("зависла стадия {:?}", showcase.stage));
    }
    let snapshot = world.resource::<ClientWorld>().snapshots.latest().cloned();
    let Some(snapshot) = snapshot else {
        return Ok(());
    };
    match showcase.stage {
        Stage::Warmup => {
            if !crate::shader_warmup::finished(world)
                || world.resource::<ClientWorld>().identity.is_none()
            {
                return Ok(());
            }
            let catalog = world
                .resource::<ClientWorld>()
                .skin_catalog
                .clone()
                .ok_or("нет каталога скинов")?;
            showcase.skins = catalog
                .skins
                .iter()
                .map(|skin| (skin.id.get(), skin.name.clone()))
                .collect();
            for entity in world
                .query_filtered::<Entity, With<crate::arena_view::FollowCamera>>()
                .iter(world)
                .collect::<Vec<_>>()
            {
                world
                    .entity_mut(entity)
                    .remove::<crate::arena_view::FollowCamera>();
            }
            showcase.stage = Stage::Request;
        }
        Stage::Request => {
            let (id, _) = showcase
                .skins
                .get(showcase.index)
                .cloned()
                .ok_or("нет скина")?;
            let request = world
                .non_send_mut::<EmbeddedBridge>()
                .command(&format!("/skin {id}"))?;
            showcase.request = Some(request);
            showcase.since = Instant::now();
            showcase.stage = Stage::Wait;
        }
        Stage::Wait => {
            let (id, _) = showcase
                .skins
                .get(showcase.index)
                .cloned()
                .ok_or("нет скина")?;
            let visible = world
                .query::<&CharacterVisual>()
                .iter(world)
                .any(|visual| visual.visible_skin().is_some_and(|skin| skin.get() == id));
            // Let the new model settle into its first frame before turning.
            if visible && showcase.since.elapsed().as_secs_f32() > 0.6 {
                showcase.since = Instant::now();
                showcase.stage = if showcase.close.is_some() {
                    showcase.motion = 0;
                    showcase.orbit = Some(Instant::now());
                    Stage::Motion
                } else {
                    Stage::Turn
                };
            }
        }
        Stage::Turn => {
            if showcase.since.elapsed().as_secs_f32() >= TURN_SECONDS {
                showcase.index += 1;
                showcase.stage = if showcase.index < showcase.skins.len() {
                    Stage::Request
                } else {
                    showcase.motion = 0;
                    showcase.since = Instant::now();
                    Stage::Motion
                };
            }
        }
        Stage::Motion => {
            let Some((_, keys, seconds)) = MOTION.get(showcase.motion).copied() else {
                hold(world, showcase, &[])?;
                if showcase.close.is_some() && showcase.index + 1 < showcase.skins.len() {
                    showcase.index += 1;
                    showcase.stage = Stage::Request;
                    return Ok(());
                }
                world.write_message(AppExit::Success);
                showcase.stage = Stage::Done;
                return Ok(());
            };
            // Jumps are taps; everything else is held for the whole entry.
            let elapsed = showcase.since.elapsed().as_secs_f32();
            let wanted: Vec<KeyCode> = keys
                .iter()
                .copied()
                .filter(|key| *key != KeyCode::Space || elapsed < 0.15)
                .collect();
            hold(world, showcase, &wanted)?;
            if elapsed >= seconds {
                showcase.motion += 1;
                showcase.since = Instant::now();
            }
        }
        Stage::Done => {}
    }
    if showcase.stage == Stage::Motion {
        // From the side, a little ahead, following the character.
        if let Some(player) = snapshot.players.first() {
            let feet = Vec3::from_array(player.position) - Vec3::Y * (player.capsule_height * 0.5);
            // Close-up: from the knees to the neck.
            let focus = feet + Vec3::Y * if showcase.orbit.is_some() { 1.1 } else { 0.9 };
            // Close enough to read the motion; x 2.4 stays clear of the arena
            // roof block at x 4–8 that hid the character from 4.2 m.
            let wanted = if let Some(orbit) = showcase.orbit {
                // Close-up review: around the torso at arm's length.
                let angle = orbit.elapsed().as_secs_f32() * 0.7;
                // From above like the game camera: down onto the collar,
                // shoulders and back.
                focus + Vec3::new(angle.sin() * 1.3, 0.75, angle.cos() * 1.3)
            } else {
                focus + Vec3::new(2.4, 0.35, -0.7)
            };
            for mut transform in world
                .query_filtered::<&mut Transform, With<Camera3d>>()
                .iter_mut(world)
            {
                let position = if showcase.orbit.is_some() {
                    wanted
                } else {
                    transform.translation.lerp(wanted, 0.2)
                };
                *transform = Transform::from_translation(position).looking_at(focus, Vec3::Y);
            }
        }
        if let Some(folder) = showcase.close.clone()
            && showcase
                .last_shot
                .is_none_or(|last| last.elapsed().as_secs_f32() >= CLOSE_SHOT_SECONDS)
        {
            showcase.last_shot = Some(Instant::now());
            let id = showcase.skins.get(showcase.index).map_or(0, |(id, _)| *id);
            let path = folder.join(format!(
                "skin{id}-{:02}-{:04}.png",
                showcase.motion, showcase.shots
            ));
            showcase.shots += 1;
            world
                .spawn(Screenshot::primary_window())
                .observe(save_to_disk(path));
        }
        return Ok(());
    }
    // Orbit: full body, slightly from above, once around per skin.
    if let Some(player) = snapshot.players.first() {
        let feet = Vec3::from_array(player.position) - Vec3::Y * (player.capsule_height * 0.5);
        let focus = feet + Vec3::Y * 0.95;
        let turn = if showcase.stage == Stage::Turn {
            showcase.since.elapsed().as_secs_f32() / TURN_SECONDS
        } else {
            0.0
        };
        let angle = turn * std::f32::consts::TAU;
        let eye = focus + Vec3::new(angle.sin() * 2.45, 0.2, -angle.cos() * 2.45);
        for mut transform in world
            .query_filtered::<&mut Transform, With<Camera3d>>()
            .iter_mut(world)
        {
            *transform = Transform::from_translation(eye).looking_at(focus, Vec3::Y);
        }
    }
    Ok(())
}

/// Press and release keys so that exactly `wanted` is held.
fn hold(world: &mut World, showcase: &mut Showcase, wanted: &[KeyCode]) -> Result<(), String> {
    for code in KEYS {
        let down = wanted.contains(&code);
        if down != showcase.held.contains(&code) {
            key(world, code, down)?;
            if down {
                showcase.held.push(code);
            } else {
                showcase.held.retain(|held| *held != code);
            }
        }
    }
    Ok(())
}

fn key(world: &mut World, code: KeyCode, down: bool) -> Result<(), String> {
    let window = world
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(world)
        .map_err(|error| error.to_string())?;
    world.write_message(KeyboardInput {
        window,
        key_code: code,
        logical_key: Key::Unidentified(NativeKey::Unidentified),
        state: if down {
            ButtonState::Pressed
        } else {
            ButtonState::Released
        },
        text: None,
        repeat: false,
    });
    Ok(())
}

fn hold_poses(showcase: Res<Showcase>, mut players: Query<&mut AnimationPlayer>) {
    // Static poses only while the skins are presented, not in motion.
    if matches!(showcase.stage, Stage::Warmup | Stage::Motion | Stage::Done) {
        return;
    }
    for mut player in &mut players {
        player.pause_all();
    }
}

pub(crate) struct ShowcasePlugin;

impl Plugin for ShowcasePlugin {
    fn build(&self, app: &mut App) {
        let animations = app
            .world()
            .get_resource::<oren_characters::animation::library::LibraryPolicy>()
            .map_or(0, |library| {
                library
                    .clips()
                    .map(|clip| (clip.bank_path.clone(), clip.name.clone()))
                    .collect::<BTreeSet<_>>()
                    .len()
            });
        let close = std::env::var_os("OREN_SHOWCASE_CLOSE").map(PathBuf::from);
        if let Some(folder) = &close {
            let _ = std::fs::create_dir_all(folder);
        }
        app.insert_resource(Showcase {
            stage: Stage::Warmup,
            index: 0,
            since: Instant::now(),
            request: None,
            animations,
            skins: Vec::new(),
            motion: 0,
            held: Vec::new(),
            close: close.clone(),
            shots: 0,
            last_shot: None,
            frames: 0,
            frames_since: Instant::now(),
            orbit: None,
        })
        .add_systems(Update, drive)
        // Static poses: every animation player is held just before Bevy advances
        // animations. (Pausing or slowing virtual time instead also stopped the
        // video frame capture: 0.7 s of picture in a 46 s recording.)
        .add_systems(PostUpdate, hold_poses.before(bevy::app::AnimationSystems));
    }
}
