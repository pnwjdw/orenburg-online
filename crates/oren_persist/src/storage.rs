use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use thiserror::Error;

const MAX_BYTES: usize = 64 * 1024 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A storage operation failed without discarding the previous committed file.
#[derive(Debug, Error)]
pub enum StorageError {
    /// The logical key is not a portable, relative file name.
    #[error("Недопустимый ключ хранилища: {0}")]
    InvalidKey(String),
    /// A directory or file resolves outside the storage root.
    #[error("Путь хранилища выходит за корень: {0}")]
    OutsideRoot(PathBuf),
    /// A document exceeds its bounded allocation limit.
    #[error("Файл хранилища больше разрешённого размера ({0} байт)")]
    TooLarge(usize),
    /// Domain validation rejected the bytes before they could replace a good copy.
    #[error("Проверка данных хранилища: {0}")]
    InvalidData(String),
    /// The operating system rejected an operation.
    #[error("Хранилище: {0}")]
    Io(#[from] io::Error),
}

/// A validated, portable logical file name relative to a storage root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageKey(String);

impl StorageKey {
    /// Reject traversal, Windows devices/streams and the internal backup/temp namespace.
    pub fn new(value: &str) -> Result<Self, StorageError> {
        let invalid = || StorageError::InvalidKey(value.into());
        if value.is_empty() || value.len() > 240 || value.split('/').count() > 8 {
            return Err(invalid());
        }
        for part in value.split('/') {
            if part.is_empty()
                || part.len() > 64
                || part.starts_with('.')
                || part.ends_with('.')
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                || part.to_ascii_lowercase().ends_with(".bak")
                || part.to_ascii_lowercase().contains(".oren-write-")
            {
                return Err(invalid());
            }
            let base = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            if matches!(
                base.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ["COM", "LPT"].iter().any(|prefix| {
                base.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9')
                })
            }) {
                return Err(invalid());
            }
        }
        Ok(Self(value.into()))
    }

    /// The portable relative name; separators are always forward slashes.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Bytes accepted by a domain-specific parser and invariant check.
#[derive(Clone, Debug)]
pub struct ValidatedBytes(Vec<u8>);

impl ValidatedBytes {
    /// Validate bytes before allowing them to become a primary file or recovery copy.
    pub fn new(
        bytes: Vec<u8>,
        validate: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<Self, StorageError> {
        if bytes.len() > MAX_BYTES {
            return Err(StorageError::TooLarge(MAX_BYTES));
        }
        validate(&bytes).map_err(StorageError::InvalidData)?;
        Ok(Self(bytes))
    }

    /// The unchanged bytes that passed validation.
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

/// Which committed generation to read.
#[derive(Clone, Copy, Debug)]
pub enum CopyKind {
    /// The newest committed file.
    Primary,
    /// The previous domain-validated generation, not a blind copy of disk contents.
    Backup,
}

/// Replaceable persistence backend. Domain code owns validation and migration.
pub trait Storage: Send {
    /// Read at most `limit` bytes; a missing file is distinct from an I/O error.
    fn read(
        &self,
        key: &StorageKey,
        copy: CopyKind,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, StorageError>;

    /// Flush a verified backup first, then atomically replace the primary file.
    ///
    /// The caller supplies the last successfully validated generation. A corrupt
    /// current file is never promoted to backup. `None` preserves an existing backup.
    fn commit(
        &mut self,
        key: &StorageKey,
        current: &ValidatedBytes,
        previous: Option<&ValidatedBytes>,
    ) -> Result<(), StorageError>;
}

/// File implementation confined to a canonical userdata root.
#[derive(Debug)]
pub struct FileStorage {
    root: PathBuf,
}

impl FileStorage {
    /// Create the root without consulting the user profile or system temp directory.
    pub fn open(root: &Path) -> Result<Self, StorageError> {
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.canonicalize()?,
        })
    }

    /// The canonical directory containing this store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(
        &self,
        key: &StorageKey,
        copy: CopyKind,
        create: bool,
    ) -> Result<PathBuf, StorageError> {
        let relative = Path::new(key.as_str());
        let mut parent = self.root.clone();
        if let Some(directory) = relative.parent() {
            for component in directory.components() {
                parent.push(component);
                if create && !parent.exists() {
                    fs::create_dir(&parent)?;
                }
                match parent.canonicalize() {
                    Ok(resolved) if resolved.starts_with(&self.root) => parent = resolved,
                    Ok(_) => return Err(StorageError::OutsideRoot(parent)),
                    Err(error) if !create && error.kind() == io::ErrorKind::NotFound => {
                        // Check every existing ancestor before reporting a missing file.
                    }
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let name = relative
            .file_name()
            .ok_or_else(|| StorageError::InvalidKey(key.0.clone()))?;
        let mut path = parent.join(name);
        if matches!(copy, CopyKind::Backup) {
            let mut name = path.as_os_str().to_os_string();
            name.push(".bak");
            path = PathBuf::from(name);
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink()
                    || !metadata.is_file()
                    || !path.canonicalize()?.starts_with(&self.root)
                {
                    return Err(StorageError::OutsideRoot(path));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(path)
    }
}

impl Storage for FileStorage {
    fn read(
        &self,
        key: &StorageKey,
        copy: CopyKind,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let limit = limit.min(MAX_BYTES);
        let path = self.path(key, copy, false)?;
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if file.metadata()?.len() > limit as u64 {
            return Err(StorageError::TooLarge(limit));
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(StorageError::TooLarge(limit));
        }
        Ok(Some(bytes))
    }

    fn commit(
        &mut self,
        key: &StorageKey,
        current: &ValidatedBytes,
        previous: Option<&ValidatedBytes>,
    ) -> Result<(), StorageError> {
        let primary = self.path(key, CopyKind::Primary, true)?;
        if let Some(previous) = previous {
            let backup = self.path(key, CopyKind::Backup, true)?;
            atomic_replace(&backup, previous.as_slice(), || Ok(()))?;
        }
        atomic_replace(&primary, current.as_slice(), || Ok(()))
    }
}

struct PendingFile(PathBuf);

impl Drop for PendingFile {
    fn drop(&mut self) {
        // Only this operation's create_new file is ever removed here.
        let _ = fs::remove_file(&self.0);
    }
}

pub(crate) fn atomic_replace(
    destination: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce() -> io::Result<()>,
) -> Result<(), StorageError> {
    let name = destination
        .file_name()
        .ok_or_else(|| StorageError::InvalidKey(destination.display().to_string()))?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut temporary_name = name.to_os_string();
    temporary_name.push(format!(".oren-write-{}-{sequence}.tmp", std::process::id()));
    let temporary = destination.with_file_name(temporary_name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let pending = PendingFile(temporary);
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    before_rename()?;
    // Same-directory rename replaces a complete file; never truncate the destination.
    fs::rename(&pending.0, destination)?;
    #[cfg(unix)]
    File::open(
        destination
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent"))?,
    )?
    .sync_all()?;
    Ok(())
}
