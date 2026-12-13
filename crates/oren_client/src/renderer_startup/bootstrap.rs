//! Opt-in Windows handoff between the ordinary launcher and its one owned client.

mod wire;

use super::supervisor::{self, Attempt, Backend, Decision, Event, Failure, Notice, Supervisor};
use bevy::prelude::Resource;
use oren_persist::RuntimePaths;
use std::{
    error::Error,
    ffi::{OsStr, OsString},
    path::Path,
    process::{Child, Command, ExitCode, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wire::{BackendName, Channel, Signal};

const OPT_IN: &str = "OREN_STARTUP_SUPERVISOR";
const CHILD: &str = "OREN_STARTUP_ATTEMPT";
const ACTIVE_BACKEND: &str = "OREN_RENDER_BACKEND";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Resource)]
pub(crate) struct StartupPermission(Arc<AtomicBool>);

impl StartupPermission {
    pub(crate) fn enabled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn save_gate(&self) -> Arc<AtomicBool> {
        self.0.clone()
    }
}

#[derive(Resource)]
pub(crate) struct ChildStartup {
    attempt: Attempt,
    channel: Channel,
    sequence: u64,
    last: Option<Signal>,
    frame_sequence: Option<u64>,
    permission: StartupPermission,
}

impl ChildStartup {
    pub(crate) fn open(paths: &RuntimePaths) -> Result<Option<Self>> {
        let Some(token) = std::env::var_os(CHILD) else {
            return Ok(None);
        };
        if !cfg!(windows) || std::env::var_os(OPT_IN).as_deref() != Some(OsStr::new("1")) {
            return Err("Startup child lacks the Windows opt-in".into());
        }
        let token = token
            .to_str()
            .filter(|text| text.len() == 32)
            .ok_or("Invalid startup token")?;
        let token = u128::from_str_radix(token, 16)?;
        let backend = match std::env::var(ACTIVE_BACKEND)?.as_str() {
            "dx12" => Backend::Dx12,
            "vulkan" => Backend::Vulkan,
            _ => return Err("Invalid startup child's backend".into()),
        };
        Ok(Some(Self {
            attempt: Attempt {
                backend,
                token,
                pid: std::process::id(),
            },
            channel: Channel::open(paths.root(), token)?,
            sequence: 0,
            last: None,
            frame_sequence: None,
            permission: StartupPermission(Arc::new(AtomicBool::new(false))),
        }))
    }

    pub(crate) fn permission(&self) -> StartupPermission {
        self.permission.clone()
    }

    pub(crate) fn adapter_available(&mut self) -> Result<()> {
        self.publish(Signal::AdapterAvailable)
    }

    pub(crate) fn adapter_unavailable(&mut self) -> Result<()> {
        self.publish(Signal::AdapterUnavailable)
    }

    pub(crate) fn loading_scene_data(&mut self) -> Result<()> {
        self.publish(Signal::LoadingSceneData)
    }

    pub(crate) fn launch_error(&mut self) -> Result<()> {
        if self.last == Some(Signal::LoadingSceneData) {
            self.publish(Signal::SceneDataError)?;
        }
        Ok(())
    }

    pub(crate) fn window_state(&mut self, eligible: bool) -> Result<()> {
        if self.frame_sequence.is_none() && !self.permission.enabled() {
            self.publish(if eligible {
                Signal::ActiveWindow
            } else {
                Signal::SuspendedWindow
            })?;
        }
        Ok(())
    }

    pub(crate) fn verified_frame(&mut self, adapter_backend: wgpu::Backend) -> Result<()> {
        let agrees = matches!(
            (self.attempt.backend, adapter_backend),
            (Backend::Dx12, wgpu::Backend::Dx12) | (Backend::Vulkan, wgpu::Backend::Vulkan)
        );
        if !agrees || self.last != Some(Signal::ActiveWindow) {
            return Err(
                "Verified startup frame belongs to an ineligible renderer or window".into(),
            );
        }
        self.publish(Signal::VerifiedFrame)?;
        self.frame_sequence = Some(self.sequence);
        Ok(())
    }

    pub(crate) fn apply_permit(&self) -> Result<()> {
        if !self.permission.enabled()
            && let Some(sequence) = self.frame_sequence
            && self.channel.permitted(self.attempt, sequence)?
        {
            self.permission.0.store(true, Ordering::Release);
        }
        Ok(())
    }

    pub(crate) fn user_closed(&mut self) -> Result<()> {
        if !self.permission.enabled() {
            self.publish(Signal::UserClosed)?;
        }
        Ok(())
    }

    pub(crate) fn renderer_failed(&mut self) -> Result<()> {
        if !self.permission.enabled() {
            self.publish(Signal::RenderError)?;
        }
        Ok(())
    }

    fn publish(&mut self, signal: Signal) -> Result<()> {
        if self.last == Some(signal) {
            return Ok(());
        }
        let sequence = self.sequence + 1;
        self.channel.mark(self.attempt, sequence, signal)?;
        self.sequence = sequence;
        self.last = Some(signal);
        Ok(())
    }
}

struct Running {
    child: Child,
    attempt: Attempt,
    channel: Channel,
}

impl Running {
    fn spawn(
        root: &Path,
        exe: &Path,
        args: &[OsString],
        backend: Backend,
        token: u128,
    ) -> Result<Self> {
        let channel = Channel::open(root, token)?;
        let child = Command::new(exe)
            .current_dir(root)
            .args(args)
            .env(CHILD, format!("{token:032x}"))
            .env(ACTIVE_BACKEND, BackendName::from(backend).requested())
            .spawn()?;
        let attempt = Attempt {
            backend,
            token,
            pid: child.id(),
        };
        Ok(Self {
            child,
            attempt,
            channel,
        })
    }

    fn watch(&mut self, controller: &mut Supervisor, clock: Instant) -> Result<Outcome> {
        let mut sequence = 1;
        let mut initializing_renderer = false;
        loop {
            // A terminal child can commit its last notice immediately before
            // exit. Read its records even when try_wait has already succeeded.
            let exit = self.child.try_wait()?;
            while let Some(notice) = self.channel.next(self.attempt, sequence)? {
                initializing_renderer = notice.event == Event::AdapterAvailable;
                let decision = controller.tick(clock.elapsed(), Some(notice));
                if decision != Decision::Wait {
                    return Ok(Outcome::Decision(decision, sequence));
                }
                sequence += 1;
            }
            if let Some(status) = exit {
                if let Some(reason) =
                    Failure::before_ready_exit(status.success(), initializing_renderer)
                {
                    // Only the accepted adapter as the last committed phase
                    // establishes a renderer initialization failure.
                    let notice = Notice {
                        attempt: self.attempt,
                        sequence,
                        event: Event::Failed(reason),
                    };
                    let decision = controller.tick(clock.elapsed(), Some(notice));
                    return Ok(Outcome::Decision(decision, sequence));
                }
                return Ok(Outcome::ClosedBeforeReady);
            }
            let decision = controller.tick(clock.elapsed(), None);
            if decision != Decision::Wait {
                return Ok(Outcome::Decision(decision, 0));
            }
            thread::sleep(Duration::from_millis(75));
        }
    }

    fn finish(&mut self, outcome: &'static str, detail: &str) -> Result<()> {
        self.channel.finish(outcome, detail)
    }

    fn wait(&mut self) -> Result<ExitCode> {
        Ok(exit_code(self.child.wait()?))
    }
}

enum Outcome {
    Decision(Decision, u64),
    ClosedBeforeReady,
}

fn exit_code(status: ExitStatus) -> ExitCode {
    if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub(crate) fn launch_if_enabled() -> Result<Option<ExitCode>> {
    let cli: Vec<_> = std::env::args_os().skip(1).collect();
    if std::env::var_os(OPT_IN).as_deref() != Some(OsStr::new("1"))
        || std::env::var_os(CHILD).is_some()
        || std::env::var_os("OREN_RENDER_PIPELINE_MODE").as_deref()
            == Some(OsStr::new("synchronous"))
        || !supervisor::supervise_ordinary_launch(
            cfg!(windows),
            std::env::var_os(ACTIVE_BACKEND).as_deref(),
            cli.iter().map(OsString::as_os_str),
        )
    {
        return Ok(None);
    }

    let exe = std::env::current_exe()?;
    let paths = RuntimePaths::discover(&exe, &std::env::current_dir()?)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let token = (timestamp << 33) | (u128::from(std::process::id()) << 1);
    let clock = Instant::now();
    let mut running = Running::spawn(paths.root(), &exe, &cli, Backend::Dx12, token)?;
    let mut controller = Supervisor::new(running.attempt, clock.elapsed());
    loop {
        let outcome = match running.watch(&mut controller, clock) {
            Ok(outcome) => outcome,
            Err(error) => {
                let stop = Decision::Stop {
                    retire: running.attempt,
                    reason: Failure::SceneDataError,
                };
                supervisor::retire_owned_child(&mut running.child, running.attempt, stop)?;
                return Err(error);
            }
        };
        match outcome {
            Outcome::ClosedBeforeReady => {
                running.finish("exited_before_ready", "closed")?;
                return Ok(Some(ExitCode::SUCCESS));
            }
            Outcome::Decision(Decision::Ready(backend), sequence) => {
                if let Err(error) = running
                    .finish("ready", BackendName::from(backend).requested())
                    .and_then(|()| running.channel.permit(running.attempt, sequence))
                {
                    let stop = Decision::Stop {
                        retire: running.attempt,
                        reason: Failure::SceneDataError,
                    };
                    supervisor::retire_owned_child(&mut running.child, running.attempt, stop)?;
                    return Err(error);
                }
                return running.wait().map(Some);
            }
            Outcome::Decision(Decision::Closed, _) => {
                running.finish("user_closed", "no retry")?;
                return running.wait().map(Some);
            }
            Outcome::Decision(decision @ Decision::RetryVulkan { reason, .. }, _) => {
                let (reaped, status) =
                    supervisor::retire_owned_child(&mut running.child, running.attempt, decision)?;
                if status.success()
                    && matches!(
                        reason,
                        Failure::BootstrapTimeout | Failure::FirstFrameTimeout
                    )
                {
                    running.finish("user_closed", "closed at the deadline without retry")?;
                    return Ok(Some(exit_code(status)));
                }
                running.finish("retry_vulkan", &format!("{reason:?}, {status}"))?;
                running = Running::spawn(paths.root(), &exe, &cli, Backend::Vulkan, token | 1)?;
                if !controller.start_vulkan(reaped, running.attempt, clock.elapsed()) {
                    let stop = Decision::Stop {
                        retire: running.attempt,
                        reason: Failure::SceneDataError,
                    };
                    supervisor::retire_owned_child(&mut running.child, running.attempt, stop)?;
                    return Err("Startup fallback ownership changed".into());
                }
            }
            Outcome::Decision(decision @ Decision::Stop { reason, .. }, _) => {
                let (_, status) =
                    supervisor::retire_owned_child(&mut running.child, running.attempt, decision)?;
                running.finish("startup_failed", &format!("{reason:?}, {status}"))?;
                if !matches!(
                    reason,
                    Failure::SceneDataError | Failure::SceneDataTimeout | Failure::UnexpectedExit
                ) {
                    let (labels, _) =
                        crate::runtime_text::Labels::load(&paths.root().join("data"))?;
                    super::show_failure_window(labels.failure_title())?;
                }
                return Err(format!("Клиент не подтвердил запуск: {reason:?}").into());
            }
            Outcome::Decision(Decision::Wait, _) => {
                return Err("Invalid startup watch result".into());
            }
        }
    }
}
