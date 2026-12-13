//! Prioritize active character pipelines when testing DX12 foreground startup.
//!
//! Exhaustive skin scenarios retain the original hidden six-model warm-up.
//! The opt-in ordinary-player path waits on real visible character pipelines.

use crate::{capture_pipelines::foreground::ForegroundReadiness, startup_trace::SessionTrace};
use bevy::{ecs::system::SystemParam, prelude::*};
use oren_characters::view::CharacterAssets;
use std::ffi::OsStr;

/// Far below the ground: outside the camera frustum and every shadow cascade.
const HIDDEN_DEPTH: f32 = -400.0;
/// Long enough for the first compilation of all variants (observed ≈ 12 s on DX12).
const WARMUP_SECONDS: f32 = 18.0;

#[derive(Component)]
pub(crate) struct ShaderWarmup;

#[derive(Default, Clone, Copy)]
enum Phase {
    #[default]
    Waiting,
    Warming(f32),
    Done,
}

/// Progress of the warm-up; automatic scenarios take reference frames after it.
#[derive(Resource, Default)]
pub(crate) struct ShaderWarmupState {
    phase: Phase,
}

impl ShaderWarmupState {
    pub(crate) fn done(&self) -> bool {
        matches!(self.phase, Phase::Done)
    }
}

/// Automatic scenarios measure steady frames only: compilation hitches stretch
/// frame times and distort per-frame motion and pixel baselines.
pub(crate) fn finished(world: &World) -> bool {
    world
        .get_resource::<ShaderWarmupState>()
        .is_some_and(ShaderWarmupState::done)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Resource)]
enum DrawPolicy {
    Eager,
    CompareWithoutHidden,
    Foreground,
}

fn select_policy(
    eligible: bool,
    matrix: bool,
    opt_in: bool,
    trace: bool,
    setting: Option<&OsStr>,
) -> DrawPolicy {
    if matrix {
        return DrawPolicy::Eager;
    }
    if trace {
        match setting.and_then(OsStr::to_str) {
            Some("omit") => return DrawPolicy::CompareWithoutHidden,
            Some("retain") => return DrawPolicy::Eager,
            _ => {}
        }
    }
    if eligible && opt_in {
        DrawPolicy::Foreground
    } else {
        DrawPolicy::Eager
    }
}

pub(crate) struct ShaderWarmupPlugin {
    policy: DrawPolicy,
}

impl ShaderWarmupPlugin {
    pub(crate) fn select(eligible: bool, matrix: bool) -> Self {
        let trace = std::env::var_os("OREN_ACTOR_PIPELINE_AB").as_deref() == Some(OsStr::new("1"));
        let setting = std::env::var_os("OREN_EXPERIMENTAL_HIDDEN_SKIN_WARMUP");
        let opt_in = std::env::var_os("OREN_EXPERIMENTAL_FOREGROUND_ACTOR_STARTUP").as_deref()
            == Some(OsStr::new("1"));
        let policy = select_policy(eligible, matrix, opt_in, trace, setting.as_deref());
        if trace || policy == DrawPolicy::Foreground {
            let hidden = policy == DrawPolicy::Eager;
            info!(
                hidden,
                ?policy,
                "Actor startup experiment background rig policy"
            );
        }
        Self { policy }
    }

    pub(crate) fn foreground(&self) -> bool {
        self.policy == DrawPolicy::Foreground
    }
}

impl Plugin for ShaderWarmupPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ShaderWarmupState>()
            .insert_resource(self.policy)
            .add_systems(Update, warm_up);
    }
}

pub(crate) fn hidden_transform(index: usize) -> Transform {
    Transform::from_xyz(index as f32 * 3.0, HIDDEN_DEPTH, 0.0)
}

#[derive(SystemParam)]
struct StartupObservation<'w> {
    startup: Option<Res<'w, SessionTrace>>,
    foreground: Option<Res<'w, ForegroundReadiness>>,
}

fn warm_up(
    mut commands: Commands,
    assets: Option<Res<CharacterAssets>>,
    time: Res<Time>,
    rigs: Query<Entity, With<ShaderWarmup>>,
    mut state: ResMut<ShaderWarmupState>,
    policy: Res<DrawPolicy>,
    observation: StartupObservation,
) {
    let StartupObservation {
        startup,
        foreground,
    } = observation;
    let phase = &mut state.phase;
    match *phase {
        Phase::Waiting => {
            let Some(assets) = assets.filter(|assets| assets.ready()) else {
                return;
            };
            let scenes = if *policy == DrawPolicy::Eager {
                assets.skin_scenes()
            } else {
                Vec::new()
            };
            if let Some(startup) = &startup {
                startup.warmup("shader_warmup_queued", time.elapsed_secs(), scenes.len());
            }
            for (index, scene) in scenes.into_iter().enumerate() {
                commands.spawn((
                    ShaderWarmup,
                    Name::new("ShaderWarmup"),
                    WorldAssetRoot(scene),
                    hidden_transform(index),
                ));
            }
            *phase = Phase::Warming(time.elapsed_secs());
        }
        Phase::Warming(started) => {
            if time.elapsed_secs() - started >= WARMUP_SECONDS
                && (*policy != DrawPolicy::Foreground
                    || foreground.as_ref().is_some_and(|view| view.ready()))
            {
                if let Some(view) = foreground {
                    if view.ready() {
                        info!("Foreground character pipelines ready on the primary DX12 view");
                    }
                    view.clear();
                }
                if let Some(startup) = &startup {
                    startup.warmup(
                        "shader_warmup_elapsed",
                        time.elapsed_secs(),
                        rigs.iter().count(),
                    );
                }
                for entity in &rigs {
                    commands.entity(entity).despawn();
                }
                *phase = Phase::Done;
            }
        }
        Phase::Done => {}
    }
}
