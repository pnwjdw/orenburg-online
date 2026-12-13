//! Process-independent startup decisions. Only the parent can retire its own Child.

use std::{
    ffi::OsStr,
    io,
    process::{Child, ExitStatus},
    time::Duration,
};

pub const STARTUP_BUDGET: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Dx12,
    Vulkan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Attempt {
    pub backend: Backend,
    pub token: u128,
    pub pid: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    AdapterUnavailable,
    RenderError,
    BootstrapTimeout,
    FirstFrameTimeout,
    SceneDataError,
    SceneDataTimeout,
    UnexpectedExit,
}

impl Failure {
    pub fn before_ready_exit(succeeded: bool, initializing_renderer: bool) -> Option<Self> {
        if succeeded {
            None
        } else if initializing_renderer {
            Some(Self::RenderError)
        } else {
            Some(Self::UnexpectedExit)
        }
    }

    fn qualifies_for_fallback(self) -> bool {
        matches!(
            self,
            Self::AdapterUnavailable
                | Self::RenderError
                | Self::BootstrapTimeout
                | Self::FirstFrameTimeout
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    AdapterAvailable,
    LoadingSceneData,
    ActiveWindow,
    SuspendedWindow,
    Frame {
        visible_pbr_surfaces: u8,
        ready_frames: u8,
        usable_scene_pixels: bool,
    },
    Failed(Failure),
    UserClosed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Notice {
    pub attempt: Attempt,
    pub sequence: u64,
    pub event: Event,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Wait,
    Ready(Backend),
    RetryVulkan { retire: Attempt, reason: Failure },
    Stop { retire: Attempt, reason: Failure },
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Starting,
    LoadingSceneData,
    Active,
    Suspended,
    Ready,
    RetireForVulkan,
    Closed,
}

pub fn supervise_ordinary_launch<'a>(
    windows: bool,
    explicit_backend: Option<&OsStr>,
    args: impl IntoIterator<Item = &'a OsStr>,
) -> bool {
    if !windows || explicit_backend.is_some() {
        return false;
    }
    let mut args = args.into_iter();
    match args.next() {
        None => true,
        Some(flag) => flag == "--as-player" && args.next().is_none(),
    }
}

pub struct ReapedAttempt(Attempt);

pub struct Supervisor {
    owner: Attempt,
    stage: Stage,
    observed_at: Duration,
    stage_wait: Duration,
    active_wait: Duration,
    last_sequence: u64,
}

impl Supervisor {
    pub fn new(owner: Attempt, now: Duration) -> Self {
        Self {
            owner,
            stage: Stage::Starting,
            observed_at: now,
            stage_wait: Duration::ZERO,
            active_wait: Duration::ZERO,
            last_sequence: 0,
        }
    }

    pub fn tick(&mut self, now: Duration, notice: Option<Notice>) -> Decision {
        self.advance_clock(now);
        if matches!(
            self.stage,
            Stage::Ready | Stage::RetireForVulkan | Stage::Closed
        ) {
            return Decision::Wait;
        }
        if let Some(notice) = notice
            .filter(|notice| notice.attempt == self.owner && notice.sequence > self.last_sequence)
        {
            self.last_sequence = notice.sequence;
            match notice.event {
                Event::AdapterAvailable => {}
                Event::LoadingSceneData if self.stage == Stage::Starting => {
                    self.stage = Stage::LoadingSceneData;
                    self.stage_wait = Duration::ZERO;
                }
                Event::ActiveWindow => self.stage = Stage::Active,
                Event::SuspendedWindow => self.stage = Stage::Suspended,
                Event::Frame {
                    visible_pbr_surfaces,
                    ready_frames,
                    usable_scene_pixels,
                } if self.stage == Stage::Active
                    && visible_pbr_surfaces >= 2
                    && ready_frames >= 3
                    && usable_scene_pixels =>
                {
                    self.stage = Stage::Ready;
                    return Decision::Ready(self.owner.backend);
                }
                Event::Failed(reason) => return self.fail(reason),
                Event::UserClosed => return self.cancel(),
                _ => {}
            }
        }
        let expiry = match self.stage {
            Stage::Starting if self.stage_wait >= STARTUP_BUDGET => Some(Failure::BootstrapTimeout),
            Stage::LoadingSceneData if self.stage_wait >= STARTUP_BUDGET => {
                Some(Failure::SceneDataTimeout)
            }
            Stage::Active if self.active_wait >= STARTUP_BUDGET => Some(Failure::FirstFrameTimeout),
            _ => None,
        };
        expiry.map_or(Decision::Wait, |reason| self.fail(reason))
    }

    fn advance_clock(&mut self, now: Duration) {
        let elapsed = now.saturating_sub(self.observed_at);
        self.observed_at = now.max(self.observed_at);
        match self.stage {
            Stage::Starting | Stage::LoadingSceneData => self.stage_wait += elapsed,
            Stage::Active => self.active_wait += elapsed,
            _ => {}
        }
    }

    fn fail(&mut self, reason: Failure) -> Decision {
        if self.owner.backend == Backend::Dx12 && reason.qualifies_for_fallback() {
            self.stage = Stage::RetireForVulkan;
            Decision::RetryVulkan {
                retire: self.owner,
                reason,
            }
        } else {
            self.stage = Stage::Closed;
            Decision::Stop {
                retire: self.owner,
                reason,
            }
        }
    }

    pub fn cancel(&mut self) -> Decision {
        self.stage = Stage::Closed;
        Decision::Closed
    }

    /// The parent calls this only after reaping the previous child.
    pub fn start_vulkan(&mut self, reaped: ReapedAttempt, new: Attempt, now: Duration) -> bool {
        if self.stage != Stage::RetireForVulkan
            || reaped.0 != self.owner
            || new.backend != Backend::Vulkan
            || new.token == reaped.0.token
        {
            return false;
        }

        *self = Self::new(new, now.max(self.observed_at));
        true
    }
}

/// The process handle is the only kill target. A published notice supplies no process handle.
pub fn retire_owned_child(
    child: &mut Child,
    owner: Attempt,
    decision: Decision,
) -> io::Result<(ReapedAttempt, ExitStatus)> {
    let allowed = match decision {
        Decision::RetryVulkan { retire, .. } | Decision::Stop { retire, .. } => retire == owner,
        _ => false,
    };
    if !allowed || child.id() != owner.pid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unowned startup retirement",
        ));
    }
    if let Some(status) = child.try_wait()? {
        return Ok((ReapedAttempt(owner), status));
    }
    if let Err(error) = child.kill() {
        // The window may have closed between try_wait and kill.
        return child
            .try_wait()?
            .map(|status| (ReapedAttempt(owner), status))
            .ok_or(error);
    }
    child.wait().map(|status| (ReapedAttempt(owner), status))
}
