use serde::{Deserialize, Serialize};
use std::{
    backtrace::Backtrace,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const KEEP_RUNS: usize = 5;
const MAX_LOG_BYTES: u64 = 20 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 64 * 1024;
const OWNED_FILES: [&str; 4] = ["run.json", "game.log", "panic.txt", "active.lock"];
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    version: u16,
    application: String,
    game_version: String,
    unix_ms: u64,
}

struct Inner {
    file: File,
    _lease: File,
    directory: PathBuf,
    written: u64,
    capped: bool,
}

impl Inner {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.written.saturating_add(bytes.len() as u64) > MAX_LOG_BYTES {
            if !self.capped {
                self.file.write_all("\nЖурнал достиг лимита 20 МиБ; дальнейшие обычные события пропускаются, panic-report сохраняется отдельно.\n".as_bytes())?;
                self.capped = true;
            }
            return Ok(());
        }
        self.file.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

/// One portable run log. Clones share a writer and an OS lease that protects active runs.
#[derive(Clone)]
pub struct RunLog {
    inner: Arc<Mutex<Inner>>,
}

/// Result of pruning only recognized, inactive log runs.
#[derive(Default, Debug)]
pub struct PruneReport {
    /// Owned inactive directories that were safely removed.
    pub removed: Vec<PathBuf>,
    /// Active or modified directories preserved instead of risking user files.
    pub preserved: Vec<PathBuf>,
}

impl RunLog {
    /// Start a run under userdata/logs/runs, record the game version and keep five runs.
    pub fn start(userdata: &Path, application: &str, game_version: &str) -> io::Result<Self> {
        Self::start_with_pruning(userdata, application, game_version, Self::prune)
    }

    pub(crate) fn start_with_pruning(
        userdata: &Path,
        application: &str,
        game_version: &str,
        prune: impl FnOnce(&Path) -> io::Result<PruneReport>,
    ) -> io::Result<Self> {
        if application.is_empty()
            || application.len() > 32
            || !application
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(io::Error::other("Invalid log application"));
        }
        let runs = userdata.join("logs/runs");
        fs::create_dir_all(&runs)?;
        let unix_ms = now_ms()?;
        let directory = loop {
            let path = runs.join(format!(
                "oren-run-{unix_ms}-{}-{}",
                std::process::id(),
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        };
        let result = (|| -> io::Result<Self> {
            let lease = File::create_new(directory.join("active.lock"))?;
            lease.try_lock().map_err(io::Error::other)?;
            let manifest = Manifest {
                format: "oren-run-log".into(),
                version: 1,
                application: application.into(),
                game_version: game_version.into(),
                unix_ms,
            };
            let mut metadata = File::create_new(directory.join("run.json"))?;
            metadata.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
            metadata.sync_all()?;
            let file = File::create_new(directory.join("game.log"))?;
            let log = Self {
                inner: Arc::new(Mutex::new(Inner {
                    file,
                    _lease: lease,
                    directory: directory.clone(),
                    written: 0,
                    capped: false,
                })),
            };
            log.record(
                "INFO",
                &format!("Оренбург Онлайн {game_version}; {application}; unix_ms={unix_ms}"),
            )?;
            match prune(userdata) {
                Ok(pruned) => {
                    for path in pruned.removed {
                        log.record("INFO", &format!("Удалён старый журнал: {}", path.display()))?;
                    }
                }
                Err(error) => log.record(
                    "WARN",
                    &format!("Старые журналы сохранены: очистка недоступна: {error}"),
                )?,
            }
            Ok(log)
        })();
        if result.is_err() {
            // This call exclusively created the directory; remove only its own files.
            for name in OWNED_FILES {
                let _ = fs::remove_file(directory.join(name));
            }
            let _ = fs::remove_dir(directory);
        }
        result
    }

    /// Full path of the active log directory.
    pub fn directory(&self) -> io::Result<PathBuf> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| io::Error::other("Log mutex poisoned"))?
            .directory
            .clone())
    }

    /// Append an application event; errors are explicit and no global game state is used.
    pub fn record(&self, level: &str, message: &str) -> io::Result<()> {
        let bytes = format!("{} {level} {message}\n", now_ms()?).into_bytes();
        self.inner
            .lock()
            .map_err(|_| io::Error::other("Log mutex poisoned"))?
            .append(&bytes)
    }

    /// A per-event buffered std::io writer, usable by tracing's MakeWriter closure.
    pub fn writer(&self) -> LogWriter {
        LogWriter {
            log: self.clone(),
            pending: Vec::new(),
            truncated: false,
        }
    }

    /// Flush the active file explicitly before a clean exit or after an error.
    pub fn sync(&self) -> io::Result<()> {
        self.inner
            .lock()
            .map_err(|_| io::Error::other("Log mutex poisoned"))?
            .file
            .sync_all()
    }

    /// Install a panic hook after paths/log initialization and before worker creation.
    /// A dedicated bounded report survives ordinary log capping and includes a backtrace.
    pub fn install_panic_hook(&self) {
        let log = self.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let report = format!("{info}\n\n{}\n", Backtrace::force_capture());
            if let Err(error) = log.write_panic(&report) {
                eprintln!("Не удалось записать panic-report: {error}");
            }
            previous(info);
        }));
    }

    /// Route application and engine tracing events into this run before installing Bevy plugins.
    /// This uses tracing's standard process subscriber, not mutable global game state.
    pub fn install_tracing(&self) -> io::Result<()> {
        let log = self.clone();
        tracing_subscriber::fmt()
            .with_env_filter("info,wgpu=error,naga=warn,bevy_render=warn")
            .with_ansi(false)
            .with_writer(move || log.writer())
            .try_init()
            .map_err(|error| io::Error::other(error.to_string()))
    }

    fn write_panic(&self, report: &str) -> io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("Log mutex poisoned"))?;
        let mut end = report.len().min(256 * 1024);
        while !report.is_char_boundary(end) {
            end -= 1;
        }
        let mut file = File::create(inner.directory.join("panic.txt"))?;
        file.write_all(&report.as_bytes()[..end])?;
        file.sync_all()?;
        inner.append(b"\nERROR: panic-report recorded in panic.txt\n")?;
        inner.file.sync_all()
    }

    /// Remove old owned inactive runs; preserve anything with unknown files or links.
    /// Active runs may temporarily exceed five until a later prune after they close.
    pub fn prune(userdata: &Path) -> io::Result<PruneReport> {
        let runs = userdata.join("logs/runs");
        if !runs.is_dir() {
            return Ok(PruneReport::default());
        }
        let root = runs.canonicalize()?;
        let mut candidates = Vec::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if !kind.is_dir()
                || kind.is_symlink()
                || !owned_name(&entry.file_name().to_string_lossy())
            {
                continue;
            }
            let path = entry.path();
            if path.canonicalize()?.parent() != Some(root.as_path()) {
                continue;
            }
            let metadata = match File::open(path.join("run.json")) {
                Ok(file) => file,
                Err(_) => continue,
            };
            let mut bytes = Vec::new();
            metadata.take(8193).read_to_end(&mut bytes)?;
            if bytes.len() > 8192 {
                continue;
            }
            let manifest: Manifest = match serde_json::from_slice(&bytes) {
                Ok(manifest) => manifest,
                Err(_) => continue,
            };
            if manifest.format != "oren-run-log" || manifest.version != 1 {
                continue;
            }
            candidates.push((path, manifest.unix_ms));
        }
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut report = PruneReport::default();
        for (path, _) in candidates.into_iter().skip(KEEP_RUNS) {
            let entries = fs::read_dir(&path)?.collect::<io::Result<Vec<_>>>()?;
            let mut safe = true;
            for entry in &entries {
                let kind = entry.file_type()?;
                if !kind.is_file()
                    || kind.is_symlink()
                    || !OWNED_FILES.iter().any(|name| entry.file_name() == *name)
                {
                    safe = false;
                    break;
                }
            }
            if !safe {
                report.preserved.push(path);
                continue;
            }
            let lease = match OpenOptions::new()
                .read(true)
                .write(true)
                .open(path.join("active.lock"))
            {
                Ok(file) => file,
                Err(_) => {
                    report.preserved.push(path);
                    continue;
                }
            };
            if lease.try_lock().is_err() {
                report.preserved.push(path);
                continue;
            }
            // The lease stays held while owned content is removed. No recursive delete.
            for name in ["game.log", "panic.txt", "run.json"] {
                match fs::remove_file(path.join(name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            drop(lease);
            fs::remove_file(path.join("active.lock"))?;
            fs::remove_dir(&path)?;
            report.removed.push(path);
        }
        Ok(report)
    }
}

fn owned_name(name: &str) -> bool {
    name.strip_prefix("oren-run-").is_some_and(|rest| {
        let parts: Vec<_> = rest.split('-').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
    })
}

fn now_ms() -> io::Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
    )
    .map_err(io::Error::other)
}

/// Event-buffered writer; dropping it commits one complete event under the log mutex.
pub struct LogWriter {
    log: RunLog,
    pending: Vec<u8>,
    truncated: bool,
}
impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let keep = bytes
            .len()
            .min(MAX_EVENT_BYTES.saturating_sub(self.pending.len()));
        self.pending.extend_from_slice(&bytes[..keep]);
        self.truncated |= keep < bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if self.truncated {
            self.pending.extend_from_slice(b"\n[event truncated]\n");
        }
        let text = String::from_utf8_lossy(&self.pending);
        self.log
            .inner
            .lock()
            .map_err(|_| io::Error::other("Log mutex poisoned"))?
            .append(text.as_bytes())?;
        self.pending.clear();
        self.truncated = false;
        Ok(())
    }
}
impl Drop for LogWriter {
    fn drop(&mut self) {
        if let Err(error) = self.flush() {
            eprintln!("Ошибка журнала: {error}");
        }
    }
}
