use crate::{FileStorage, StorageError};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// Development-only locator placed beside binaries by xtask, never packaged.
pub const DEVELOPMENT_LOCATOR: &str = "oren-development.json";

/// Versioned developer locator. Runtime code contains no development drive literal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevelopmentLocator {
    /// Locator schema version, currently one.
    pub version: u32,
    /// Existing workspace root, validated before use.
    pub project_root: PathBuf,
}

/// How the runtime chose its data directory.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum RootOrigin {
    /// Data/assets are adjacent to the executable.
    Executable,
    /// Xtask-generated development locator beside the executable.
    DevelopmentLocator,
    /// Cargo launched from an existing workspace before a locator was written.
    DevelopmentWorkingDirectory,
    /// No data exists yet; keep recovery/logs adjacent to the executable.
    ExecutableFallback,
}

/// Portable root for game data and all game-owned writes.
#[derive(Debug)]
pub struct RuntimePaths {
    root: PathBuf,
    origin: RootOrigin,
    diagnostics: Vec<String>,
}

impl RuntimePaths {
    /// Discover paths from explicit inputs without changing process state.
    pub fn discover(executable: &Path, working_directory: &Path) -> Result<Self, StorageError> {
        let parent = executable
            .parent()
            .ok_or_else(|| StorageError::InvalidData("У программы нет каталога".into()))?
            .canonicalize()?;
        let mut diagnostics = Vec::new();
        let (root, origin) = if parent.join("data").is_dir() || parent.join("assets").is_dir() {
            (parent, RootOrigin::Executable)
        } else {
            let locator = parent.join(DEVELOPMENT_LOCATOR);
            let located = if locator.is_file() {
                match read_locator(&locator) {
                    Ok(root) => Some(root),
                    Err(error) => {
                        diagnostics.push(error.to_string());
                        None
                    }
                }
            } else {
                None
            };
            if let Some(root) = located {
                (root, RootOrigin::DevelopmentLocator)
            } else if is_workspace(working_directory) {
                (
                    working_directory.canonicalize()?,
                    RootOrigin::DevelopmentWorkingDirectory,
                )
            } else {
                (parent, RootOrigin::ExecutableFallback)
            }
        };
        Ok(Self {
            root,
            origin,
            diagnostics,
        })
    }

    /// Discover and activate the runtime directory before creating threads or windows.
    pub fn initialize() -> Result<Self, StorageError> {
        let paths = Self::discover(&env::current_exe()?, &env::current_dir()?)?;
        paths.activate()?;
        Ok(paths)
    }

    /// Set the process working directory once at startup for existing relative loaders.
    pub fn activate(&self) -> Result<(), StorageError> {
        FileStorage::open(&self.userdata())?;
        env::set_current_dir(&self.root)?;
        Ok(())
    }

    /// Root for packaged assets/data or the developer workspace.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// All settings, saves, screenshots, logs and game caches live here.
    pub fn userdata(&self) -> PathBuf {
        self.root.join("userdata")
    }

    /// The selection rule that supplied this root.
    pub fn origin(&self) -> RootOrigin {
        self.origin
    }

    /// Recoverable errors, such as a damaged development locator.
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
}

fn is_workspace(path: &Path) -> bool {
    path.join("Cargo.toml").is_file()
        && path.join("crates/oren_client/Cargo.toml").is_file()
        && path.join("data").is_dir()
        && path.join("assets").is_dir()
}

fn read_locator(path: &Path) -> Result<PathBuf, StorageError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 {
        return Err(StorageError::TooLarge(16 * 1024));
    }
    let locator: DevelopmentLocator = serde_json::from_slice(&bytes)
        .map_err(|error| StorageError::InvalidData(error.to_string()))?;
    if locator.version != 1
        || !locator.project_root.is_absolute()
        || !is_workspace(&locator.project_root)
    {
        return Err(StorageError::InvalidData(
            "Неверный development locator".into(),
        ));
    }
    Ok(locator.project_root.canonicalize()?)
}
