//! Video recording of the game (`/video`). Only the game's own frames are
//! recorded (Bevy screenshots of the game window, UI included), never the
//! desktop. The in-game REC badge is drawn only on frames that are not
//! captured, so it never appears in the video. Minimising the game pauses the
//! recording; leaving the game, closing the window or a panic finalises the
//! file, and the fragmented MP4 keeps everything written before a hard crash.
//! Recordings shorter than one second are deleted.

pub(crate) mod convert;
pub(crate) mod settings;

mod audio;

use oren_media as encoder;

use bevy::{
    prelude::*,
    render::view::screenshot::{Capturing, Screenshot, ScreenshotCaptured},
    window::{PrimaryWindow, WindowOccluded},
};
use convert::{MINIMUM_SECONDS, PixelOrder};
use dear_imgui_rs::{Condition, TreeNodeFlags, Ui};
use settings::{AUDIO_BITRATES, Codec, FRAME_RATES, Quality, Resolution, VideoSettings};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Recording time that excludes pauses.
#[derive(Debug, Default)]
pub(crate) struct Clock {
    state: Mutex<(Duration, Option<Instant>)>,
    /// Audio callbacks drop input while set.
    paused: Arc<AtomicBool>,
}

impl Clock {
    fn running() -> Self {
        Self {
            state: Mutex::new((Duration::ZERO, Some(Instant::now()))),
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn now(&self) -> Duration {
        let Ok(state) = self.state.lock() else {
            return Duration::ZERO;
        };
        state.0 + state.1.map_or(Duration::ZERO, |since| since.elapsed())
    }

    pub fn set_paused(&self, pause: bool) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        match (pause, state.1) {
            (true, Some(since)) => {
                state.0 += since.elapsed();
                state.1 = None;
            }
            (false, None) => state.1 = Some(Instant::now()),
            _ => {}
        }
        self.paused.store(pause, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
}

/// One captured game frame.
struct Frame {
    pixels: Vec<u8>,
    size: (u32, u32),
    order: PixelOrder,
    time: Duration,
}

/// Signals shared with the recorder thread and the panic hook.
#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    done: Mutex<bool>,
    finished: Condvar,
}

impl Shared {
    fn wait(&self, timeout: Duration) {
        let Ok(done) = self.done.lock() else {
            return;
        };
        let _ = self
            .finished
            .wait_timeout_while(done, timeout, |done| !*done);
    }
}

/// How a recording ended.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    Saved {
        path: PathBuf,
        seconds: f64,
    },
    /// Shorter than [`MINIMUM_SECONDS`]; the file was deleted.
    TooShort,
    Failed(String),
}

struct Session {
    frames: SyncSender<Frame>,
    clock: Arc<Clock>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<Outcome>>,
    path: PathBuf,
    size: (u32, u32),
    fps: u32,
    next_frame: Duration,
    warnings: Arc<Mutex<Vec<String>>>,
}

/// Frame counters of the running recording, logged when it stops: requested
/// screenshots, delivered captures, frames dropped for a busy encoder, written.
static COUNTERS: [std::sync::atomic::AtomicUsize; 4] = [
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
    std::sync::atomic::AtomicUsize::new(0),
];

fn count(index: usize) {
    COUNTERS[index].fetch_add(1, Ordering::Relaxed);
}

/// Sessions the panic hook must finalise.
static ACTIVE: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

/// Finalise a running recording from a panic (or any abnormal exit path).
fn finish_from_panic() {
    let shared = ACTIVE.lock().ok().and_then(|mut active| active.take());
    if let Some(shared) = shared {
        shared.stop.store(true, Ordering::SeqCst);
        shared.wait(Duration::from_secs(5));
    }
}

/// Chain a panic hook that saves the running recording first.
pub(crate) fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        finish_from_panic();
        previous(info);
    }));
}

/// Recorder state, settings and the `/video` window.
#[derive(Resource)]
pub(crate) struct VideoRecorder {
    pub settings: VideoSettings,
    directory: PathBuf,
    default_folder: PathBuf,
    session: Option<Session>,
    /// Whether this frame is being captured (the REC badge is then hidden).
    capturing: bool,
    captured_previous: bool,
    occluded: bool,
    /// Enumerated when the window opens and on «Обновить».
    microphones: Option<Vec<String>>,
    pub last: Option<Outcome>,
    status: Option<String>,
    /// Fixed output file (demo recordings); otherwise a dated name is used.
    pub fixed_path: Option<PathBuf>,
    /// Persist settings edits (off in automatic scenarios).
    pub persist: bool,
}

impl VideoRecorder {
    pub fn new(directory: &Path, game_root: &Path) -> Self {
        Self {
            settings: settings::load(directory),
            directory: directory.to_owned(),
            default_folder: game_root.join("videos"),
            session: None,
            capturing: false,
            captured_previous: false,
            occluded: false,
            microphones: None,
            last: None,
            status: None,
            fixed_path: None,
            persist: true,
        }
    }

    /// Folder recordings go to.
    pub fn folder(&self) -> PathBuf {
        let folder = self.settings.folder.trim();
        if folder.is_empty() {
            self.default_folder.clone()
        } else {
            PathBuf::from(folder)
        }
    }

    /// Start recording a window of `window` physical pixels.
    pub fn start(&mut self, window: (u32, u32)) {
        if self.session.is_some() {
            return;
        }
        match self.open(window) {
            Ok(session) => {
                if let Ok(mut active) = ACTIVE.lock() {
                    *active = Some(session.shared.clone());
                }
                info!("Видео: запись в {}", session.path.display());
                self.status = None;
                self.session = Some(session);
            }
            Err(failure) => {
                warn!("Видео: {failure}");
                self.last = Some(Outcome::Failed(failure));
            }
        }
    }

    fn open(&mut self, window: (u32, u32)) -> Result<Session, String> {
        {
            let path = match &self.fixed_path {
                Some(path) => path.clone(),
                None => {
                    let folder = self.folder();
                    std::fs::create_dir_all(&folder)
                        .map_err(|failure| format!("папка {}: {failure}", folder.display()))?;
                    convert::unique_path(
                        &folder,
                        &convert::file_name(oren_shared::GAME_TITLE, encoder::local_stamp()),
                    )
                }
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|failure| failure.to_string())?;
            }
            let size = convert::output_size(window, self.settings.resolution);
            let format = encoder::Format {
                width: size.0,
                height: size.1,
                fps: self.settings.fps,
                bitrate: convert::bitrate(size, self.settings.fps, self.settings.quality),
                codec: match self.settings.codec {
                    Codec::H264 => encoder::VideoCodec::H264,
                    Codec::Hevc => encoder::VideoCodec::Hevc,
                },
                audio_kbps: self
                    .settings
                    .has_audio()
                    .then_some(self.settings.audio_bitrate),
            };
            let (frames, receiver) = sync_channel(6);
            let clock = Arc::new(Clock::running());
            let shared = Arc::new(Shared::default());
            let warnings = Arc::new(Mutex::new(Vec::new()));
            let (ready_sender, ready) = sync_channel(1);
            let worker = {
                let (path, clock, shared, warnings) = (
                    path.clone(),
                    clock.clone(),
                    shared.clone(),
                    warnings.clone(),
                );
                let settings = self.settings.clone();
                std::thread::Builder::new()
                    .name("video".into())
                    .spawn(move || {
                        let outcome = record(
                            &path,
                            &format,
                            &settings,
                            receiver,
                            &clock,
                            &shared,
                            &warnings,
                            ready_sender,
                        );
                        if let Ok(mut done) = shared.done.lock() {
                            *done = true;
                        }
                        shared.finished.notify_all();
                        outcome
                    })
                    .map_err(|failure| failure.to_string())?
            };
            // Wait until the file is open so failures show at once.
            match ready.recv_timeout(Duration::from_secs(10)) {
                Ok(Ok(())) => {}
                Ok(Err(failure)) => {
                    let _ = worker.join();
                    return Err(failure);
                }
                Err(_) => {
                    shared.stop.store(true, Ordering::SeqCst);
                    return Err("кодировщик не ответил".into());
                }
            }
            Ok(Session {
                frames,
                clock,
                shared,
                worker: Some(worker),
                path,
                size,
                fps: self.settings.fps,
                next_frame: Duration::ZERO,
                warnings,
            })
        }
    }

    /// Stop and finalise the recording (blocks until the file is closed).
    pub fn stop(&mut self) {
        let Some(mut session) = self.session.take() else {
            return;
        };
        if let Ok(mut active) = ACTIVE.lock() {
            active.take();
        }
        session.shared.stop.store(true, Ordering::SeqCst);
        let outcome = session
            .worker
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or_else(|| Outcome::Failed("поток записи завершился аварийно".into()));
        let [requested, delivered, dropped, written] = COUNTERS
            .each_ref()
            .map(|counter| counter.swap(0, Ordering::Relaxed));
        info!(
            "Видео: кадров запрошено {requested}, получено {delivered}, отброшено {dropped}, записано {written}"
        );
        match &outcome {
            Outcome::Saved { path, seconds } => {
                info!("Видео: сохранено {} ({seconds:.1} с)", path.display())
            }
            Outcome::TooShort => info!("Видео: короче секунды, не сохранено"),
            Outcome::Failed(failure) => warn!("Видео: {failure}"),
        }
        self.last = Some(outcome);
    }

    fn save_settings(&mut self) {
        if !self.persist {
            return;
        }
        self.status = settings::save(&self.directory, &self.settings)
            .err()
            .map(|failure| format!("Настройки не сохранены: {failure}"));
    }
}

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    path: &Path,
    format: &encoder::Format,
    settings: &VideoSettings,
    frames: Receiver<Frame>,
    clock: &Clock,
    shared: &Shared,
    warnings: &Mutex<Vec<String>>,
    ready: SyncSender<Result<(), String>>,
) -> Outcome {
    let runtime = match encoder::Runtime::start() {
        Ok(runtime) => runtime,
        Err(failure) => {
            let _ = ready.send(Err(failure.clone()));
            return Outcome::Failed(failure);
        }
    };
    let mut writer = match encoder::Writer::create(path, format) {
        Ok(writer) => writer,
        Err(failure) => {
            let _ = ready.send(Err(failure.clone()));
            return Outcome::Failed(failure);
        }
    };
    if writer.codec() != format.codec
        && let Ok(mut list) = warnings.lock()
    {
        list.push("HEVC недоступен, записывается H.264".into());
    }
    let sources = format
        .audio_kbps
        .map(|_| audio::Sources::start(settings, clock.paused.clone()));
    if let (Some(sources), Ok(mut list)) = (&sources, warnings.lock()) {
        list.extend(sources.warnings.iter().cloned());
    }
    let _ = ready.send(Ok(()));
    let mut written_audio: u64 = 0;
    let mut nv12 = Vec::new();
    let mut failure = None;
    let mut last_frame: Option<Duration> = None;
    // Audio trails the clock a little so late callbacks still make it in.
    let latency = Duration::from_millis(120);
    let pump = |writer: &mut encoder::Writer, until: Duration, written: &mut u64| {
        let Some(sources) = &sources else {
            return Ok(());
        };
        let target = (until.as_secs_f64() * convert::AUDIO_RATE as f64) as u64;
        if target <= *written {
            return Ok(());
        }
        let count = (target - *written) as usize;
        let mut guards: Vec<_> = sources
            .tracks
            .iter()
            .filter_map(|track| track.lock().ok())
            .collect();
        let mut tracks: Vec<&mut convert::Track> = guards.iter_mut().map(|g| &mut **g).collect();
        let pcm = convert::mix(&mut tracks, count);
        drop(guards);
        let start = Duration::from_secs_f64(*written as f64 / convert::AUDIO_RATE as f64);
        *written = target;
        writer.audio(&pcm, start)
    };
    loop {
        // Every queued frame before the audio: one frame per pass let the audio
        // run ahead, and the sink writer throttled it until the picture stalled
        // (49 of 1574 frames written in a 77 s recording).
        let mut pending = Vec::new();
        match frames.recv_timeout(Duration::from_millis(10)) {
            Ok(frame) => {
                pending.push(frame);
                pending.extend(frames.try_iter());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        for frame in pending {
            {
                // Monotonic, at most one frame per encoder tick.
                let time = last_frame.map_or(frame.time, |last| {
                    frame.time.max(last + Duration::from_millis(1))
                });
                if convert::to_nv12(
                    &frame.pixels,
                    frame.size,
                    frame.order,
                    (format.width, format.height),
                    &mut nv12,
                ) {
                    if let Err(error) = writer.video(&nv12, time) {
                        failure = Some(error);
                        break;
                    }
                    last_frame = Some(time);
                    count(3);
                }
            }
        }
        if failure.is_some() || shared.stop.load(Ordering::SeqCst) {
            break;
        }
        // While pictures flow, the audio stays at most 0.25 s ahead of them.
        let now = clock.now();
        let until = match last_frame {
            Some(last) if now.saturating_sub(last) < Duration::from_millis(500) => now
                .saturating_sub(latency)
                .min(last + Duration::from_millis(250)),
            _ => now.saturating_sub(latency),
        };
        if !clock.is_paused()
            && let Err(error) = pump(&mut writer, until, &mut written_audio)
        {
            failure = Some(error);
            break;
        }
    }
    let seconds = clock.now().as_secs_f64();
    if failure.is_none()
        && let Err(error) = pump(&mut writer, clock.now(), &mut written_audio)
    {
        failure = Some(error);
    }
    let finished = writer.finish();
    drop(sources);
    drop(runtime);
    if let Some(failure) = failure.or(finished.err()) {
        return Outcome::Failed(failure);
    }
    if seconds < MINIMUM_SECONDS || last_frame.is_none() {
        let _ = std::fs::remove_file(path);
        return Outcome::TooShort;
    }
    Outcome::Saved {
        path: path.to_owned(),
        seconds,
    }
}

/// Pause while the game window is minimised or fully hidden.
fn pause_when_hidden(
    mut recorder: ResMut<VideoRecorder>,
    mut occlusion: MessageReader<WindowOccluded>,
    windows: Query<&Window, With<PrimaryWindow>>,
) {
    for event in occlusion.read() {
        recorder.occluded = event.occluded;
    }
    let minimised = windows
        .single()
        .is_ok_and(|window| window.physical_width() == 0 || window.physical_height() == 0);
    let hidden = recorder.occluded || minimised;
    if let Some(session) = &recorder.session
        && session.clock.is_paused() != hidden
    {
        session.clock.set_paused(hidden);
    }
}

/// Request a capture of this frame when one is due. Never two frames in a row,
/// so the REC badge is visible in the game on the frames in between.
fn capture(mut commands: Commands, mut recorder: ResMut<VideoRecorder>) {
    let previous = recorder.capturing;
    recorder.captured_previous = previous;
    recorder.capturing = false;
    let Some(session) = recorder.session.as_mut() else {
        return;
    };
    if session.clock.is_paused() || previous {
        return;
    }
    let now = session.clock.now();
    if now < session.next_frame {
        return;
    }
    let period = Duration::from_secs_f64(1.0 / session.fps as f64);
    session.next_frame = (session.next_frame + period).max(now.saturating_sub(period));
    let sender = session.frames.clone();
    commands
        .spawn((Screenshot::primary_window(), VideoFrame))
        .observe(move |captured: On<ScreenshotCaptured>| {
            let image = &captured.image;
            let order = match image.texture_descriptor.format {
                bevy::render::render_resource::TextureFormat::Bgra8Unorm
                | bevy::render::render_resource::TextureFormat::Bgra8UnormSrgb => PixelOrder::Bgra,
                bevy::render::render_resource::TextureFormat::Rgba8Unorm
                | bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb => PixelOrder::Rgba,
                _ => return,
            };
            let Some(pixels) = image.data.clone() else {
                return;
            };
            let frame = Frame {
                pixels,
                size: (image.width(), image.height()),
                order,
                time: now,
            };
            count(1);
            if let Err(TrySendError::Full(_)) = sender.try_send(frame) {
                // The encoder is behind: drop the frame rather than stall the game.
                count(2);
            }
        });
    recorder.capturing = true;
    count(0);
}

/// Screenshots requested by anything but the recorder, not yet taken.
type OtherPendingScreenshot = (With<Screenshot>, Without<VideoFrame>, Without<Capturing>);

/// Runs once per frame after `Last`.
#[derive(bevy::ecs::schedule::ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct VideoFinal;

/// Marks screenshots taken for the video.
#[derive(Component)]
pub(crate) struct VideoFrame;

/// Bevy captures one screenshot per window and frame and drops the others, so
/// a video frame gives way to any other screenshot requested in the same frame
/// (scenario evidence, future photo mode).
fn yield_to_other_screenshots(
    mut commands: Commands,
    ours: Query<Entity, (With<VideoFrame>, Without<Capturing>)>,
    others: Query<(), OtherPendingScreenshot>,
) {
    if others.is_empty() {
        return;
    }
    for entity in &ours {
        commands.entity(entity).despawn();
    }
}

/// Finalise when the game exits.
fn finish_on_exit(mut exits: MessageReader<AppExit>, mut recorder: ResMut<VideoRecorder>) {
    if exits.read().next().is_some() {
        recorder.stop();
    }
}

/// Start a requested demo recording once the scene is ready.
#[derive(Resource)]
pub(crate) struct AutoRecord {
    pub ready: fn(&World) -> bool,
}

fn auto_record(world: &mut World) {
    let Some(ready) = world.get_resource::<AutoRecord>().map(|auto| auto.ready) else {
        return;
    };
    if !ready(world) {
        return;
    }
    let size = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .iter(world)
        .next()
        .map(|window| (window.physical_width(), window.physical_height()));
    world.remove_resource::<AutoRecord>();
    if let (Some(size), Some(mut recorder)) = (size, world.get_resource_mut::<VideoRecorder>()) {
        recorder.start(size);
    }
}

fn clock_text(time: Duration) -> String {
    let seconds = time.as_secs();
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn codec_label(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "MP4 · H.264 + AAC (открывается везде)",
        Codec::Hevc => "MP4 · H.265/HEVC + AAC (файлы меньше)",
    }
}

fn resolution_label(resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Window => "Как окно игры",
        Resolution::P480 => "480p",
        Resolution::P720 => "720p (HD)",
        Resolution::P1080 => "1080p (Full HD)",
        Resolution::P1440 => "1440p (2K)",
    }
}

fn quality_label(quality: Quality) -> &'static str {
    match quality {
        Quality::Low => "Низкое",
        Quality::Medium => "Среднее",
        Quality::High => "Высокое",
        Quality::Maximum => "Максимальное",
    }
}

fn combo<T: Copy + PartialEq>(
    ui: &Ui,
    label: &str,
    value: &mut T,
    all: &[T],
    name: impl Fn(T) -> String,
) -> bool {
    let names: Vec<String> = all.iter().map(|&item| name(item)).collect();
    let mut index = all.iter().position(|item| item == value).unwrap_or(0);
    if ui.combo_simple_string(label, &mut index, &names) {
        *value = all[index];
        return true;
    }
    false
}

impl VideoRecorder {
    /// The `/video` window. `open` is toggled by the chat command.
    pub fn draw(&mut self, ui: &Ui, open: &mut bool, window: (u32, u32)) {
        self.draw_badge(ui);
        if !*open {
            return;
        }
        if self.microphones.is_none() {
            self.microphones = Some(audio::microphones());
        }
        let microphones = self.microphones.clone().unwrap_or_default();
        let mut keep = true;
        let mut changed = false;
        let mut toggle = false;
        ui.window("Запись видео (/video)###video")
            .opened(&mut keep)
            .size([460.0, 640.0], Condition::FirstUseEver)
            .position([400.0, 60.0], Condition::FirstUseEver)
            .build(|| {
                match &self.session {
                    Some(session) => {
                        let state = if session.clock.is_paused() {
                            "Пауза — игра свёрнута"
                        } else {
                            "Идёт запись"
                        };
                        ui.text_colored(
                            [1.0, 0.35, 0.3, 1.0],
                            format!("{state}  {}", clock_text(session.clock.now())),
                        );
                        ui.text_wrapped(format!(
                            "{} × {}, файл: {}",
                            session.size.0,
                            session.size.1,
                            session.path.display()
                        ));
                        if let Ok(list) = session.warnings.lock() {
                            for warning in list.iter() {
                                ui.text_colored([1.0, 0.8, 0.3, 1.0], warning);
                            }
                        }
                    }
                    None => ui.text("Запись не идёт"),
                }
                let label = if self.session.is_some() {
                    "Остановить запись"
                } else {
                    "Начать запись"
                };
                if ui.button(label) {
                    toggle = true;
                }
                match &self.last {
                    Some(Outcome::Saved { path, seconds }) => {
                        ui.text_wrapped(format!("Сохранено ({seconds:.1} с): {}", path.display()))
                    }
                    Some(Outcome::TooShort) => {
                        ui.text_wrapped("Ролик короче 1 секунды не сохранён.")
                    }
                    Some(Outcome::Failed(failure)) => {
                        ui.text_colored([1.0, 0.45, 0.4, 1.0], format!("Ошибка: {failure}"))
                    }
                    None => {}
                }
                if let Some(status) = &self.status {
                    ui.text_colored([1.0, 0.8, 0.3, 1.0], status);
                }
                ui.separator();
                let locked = self.session.is_some();
                let _disabled = locked.then(|| ui.begin_disabled());
                if locked {
                    ui.text_disabled("Настройки меняются, когда запись остановлена.");
                }
                let settings = &mut self.settings;
                if ui.collapsing_header("Видео", TreeNodeFlags::DEFAULT_OPEN) {
                    changed |= combo(
                        ui,
                        "Формат",
                        &mut settings.codec,
                        &[Codec::H264, Codec::Hevc],
                        |c| codec_label(c).into(),
                    );
                    changed |= combo(
                        ui,
                        "Разрешение",
                        &mut settings.resolution,
                        &Resolution::ALL,
                        |r| {
                            let (w, h) = convert::output_size(window, r);
                            format!("{} — {w}×{h}", resolution_label(r))
                        },
                    );
                    changed |= combo(
                        ui,
                        "Кадров в секунду",
                        &mut settings.fps,
                        &FRAME_RATES,
                        |f| f.to_string(),
                    );
                    if settings.fps == 60 {
                        ui.text_disabled("60 кадров/с — при частоте экрана от 120 Гц.");
                    }
                    changed |= combo(
                        ui,
                        "Качество",
                        &mut settings.quality,
                        &Quality::ALL,
                        |q| {
                            let size = convert::output_size(window, settings.resolution);
                            let mbps = convert::bitrate(size, settings.fps, q) as f64 / 1e6;
                            format!("{} — {mbps:.1} Мбит/с", quality_label(q))
                        },
                    );
                }
                if ui.collapsing_header("Звук", TreeNodeFlags::DEFAULT_OPEN) {
                    changed |= ui.checkbox("Звук игры", &mut settings.record_game);
                    if settings.record_game {
                        changed |=
                            ui.slider_f32("Громкость игры", &mut settings.game_volume, 0.0, 2.0);
                    }
                    changed |= ui.checkbox(
                        "Звук Windows (всё, что играет на компьютере)",
                        &mut settings.record_system,
                    );
                    if settings.record_system {
                        changed |= ui.slider_f32(
                            "Громкость Windows",
                            &mut settings.system_volume,
                            0.0,
                            2.0,
                        );
                    }
                    changed |= ui.checkbox("Микрофон", &mut settings.record_microphone);
                    if settings.record_microphone {
                        let mut names = vec!["Микрофон Windows по умолчанию".to_owned()];
                        names.extend(microphones.iter().cloned());
                        let mut index = microphones
                            .iter()
                            .position(|name| *name == settings.microphone)
                            .map_or(0, |index| index + 1);
                        if ui.combo_simple_string("Устройство", &mut index, &names) {
                            settings.microphone = if index == 0 {
                                String::new()
                            } else {
                                microphones[index - 1].clone()
                            };
                            changed = true;
                        }
                        if ui.button("Обновить список микрофонов") {
                            self.microphones = None;
                        }
                        changed |= ui.slider_f32(
                            "Громкость микрофона",
                            &mut settings.microphone_volume,
                            0.0,
                            2.0,
                        );
                    }
                    changed |= combo(
                        ui,
                        "Битрейт звука",
                        &mut settings.audio_bitrate,
                        &AUDIO_BITRATES,
                        |k| format!("{k} кбит/с AAC"),
                    );
                }
                if ui.collapsing_header("Файлы", TreeNodeFlags::DEFAULT_OPEN) {
                    changed |= ui
                        .input_text("Папка (пусто — рядом с игрой)", &mut settings.folder)
                        .build();
                    ui.text_wrapped(format!("Сохраняется в: {}", {
                        let folder = settings.folder.trim();
                        if folder.is_empty() {
                            self.default_folder.display().to_string()
                        } else {
                            folder.to_owned()
                        }
                    }));
                    ui.text_disabled("Имя: «Оренбург Онлайн ГГГГ-ММ-ДД ЧЧ-ММ-СС.mp4».");
                    ui.text_disabled("Ролики короче 1 секунды не сохраняются.");
                    changed |= ui.checkbox(
                        "Значок записи в игре (в ролик не попадает)",
                        &mut settings.indicator,
                    );
                }
            });
        if changed && self.settings.validate().is_ok() {
            self.save_settings();
        }
        if toggle {
            if self.session.is_some() {
                self.stop();
            } else {
                self.start(window);
            }
        }
        *open = keep;
    }

    /// REC badge at the bottom right, only on frames that are not captured.
    fn draw_badge(&self, ui: &Ui) {
        let Some(session) = &self.session else {
            return;
        };
        if !self.settings.indicator || self.capturing {
            return;
        }
        let [width, height] = ui.io().display_size();
        let draw = ui.get_foreground_draw_list();
        let (right, bottom) = (width - 16.0, height - 16.0);
        let paused = session.clock.is_paused();
        let text = format!("REC {}", clock_text(session.clock.now()));
        let box_width = 30.0 + text.chars().count() as f32 * 10.5;
        draw.add_rect(
            [right - box_width, bottom - 32.0],
            [right, bottom],
            [0.0, 0.0, 0.0, 0.55],
        )
        .filled(true)
        .rounding(6.0)
        .build();
        let red = if paused {
            [0.6, 0.6, 0.6, 1.0]
        } else {
            [0.95, 0.12, 0.1, 1.0]
        };
        draw.add_circle([right - box_width + 15.0, bottom - 16.0], 7.0, red)
            .filled(true)
            .build();
        draw.add_text(
            [right - box_width + 28.0, bottom - 27.0],
            [1.0, 1.0, 1.0, 1.0],
            text,
        );
    }
}

pub(crate) struct VideoPlugin {
    pub settings_directory: PathBuf,
    pub game_root: PathBuf,
    /// Record the whole run to this file (demo videos).
    pub record_to: Option<PathBuf>,
    pub ready: fn(&World) -> bool,
}

impl Plugin for VideoPlugin {
    fn build(&self, app: &mut App) {
        let mut recorder = VideoRecorder::new(&self.settings_directory, &self.game_root);
        if let Some(path) = &self.record_to {
            recorder.fixed_path = Some(path.clone());
            // The badge stays on: the scenario screenshots show it in the game,
            // the video frames prove it is never recorded.
            recorder.settings = VideoSettings {
                record_system: false,
                ..VideoSettings::default()
            };
            recorder.persist = false;
            app.insert_resource(AutoRecord { ready: self.ready });
        }
        app.insert_resource(recorder)
            .add_systems(PreUpdate, (pause_when_hidden, auto_record, capture).chain())
            .add_systems(Last, finish_on_exit);
        // After every `Last` system, so screenshots requested there (scenario
        // evidence) are already spawned when the video frame decides to yield.
        app.init_schedule(VideoFinal);
        app.world_mut()
            .resource_mut::<bevy::app::MainScheduleOrder>()
            .insert_after(Last, VideoFinal);
        app.add_systems(VideoFinal, yield_to_other_screenshots);
    }
}
