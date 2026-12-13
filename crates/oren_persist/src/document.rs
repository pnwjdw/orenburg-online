use crate::{CopyKind, Storage, StorageError, StorageKey, ValidatedBytes};

/// Which validated generation supplied a loaded document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentSource {
    /// The current primary file was valid.
    Primary,
    /// The primary was missing, unreadable or invalid; the backup was valid.
    Backup,
    /// Neither disk generation was valid; the caller's defaults were used.
    Defaults,
}

/// A domain value together with recovery diagnostics.
#[derive(Debug)]
pub struct LoadedDocument<T> {
    /// Parsed and migrated value, or caller-supplied defaults.
    pub value: T,
    /// The accepted generation.
    pub source: DocumentSource,
    /// Rejected generations and I/O failures, for the log and recovery UI.
    pub diagnostics: Vec<String>,
}

/// Validation-aware repository retaining the last good bytes across failed saves.
pub struct DocumentStore<S: Storage> {
    storage: S,
    key: StorageKey,
    limit: usize,
    last_good: Option<ValidatedBytes>,
}

impl<S: Storage> DocumentStore<S> {
    /// Create a repository for one bounded, versioned domain document.
    pub fn new(storage: S, key: StorageKey, limit: usize) -> Self {
        Self {
            storage,
            key,
            limit,
            last_good: None,
        }
    }

    /// Validate the primary, then backup, then use defaults. The decoder performs migrations.
    ///
    /// No damaged generation is silently promoted to a recovery copy, and loading
    /// alone never overwrites a file. The caller decides when to persist recovery.
    pub fn load<T>(
        &mut self,
        defaults: T,
        decode: impl Fn(&[u8]) -> Result<T, String>,
    ) -> LoadedDocument<T> {
        let mut diagnostics = Vec::new();
        self.last_good = None;
        for (copy, source) in [
            (CopyKind::Primary, DocumentSource::Primary),
            (CopyKind::Backup, DocumentSource::Backup),
        ] {
            match self.storage.read(&self.key, copy, self.limit) {
                Ok(Some(bytes)) => match decode(&bytes) {
                    Ok(value) => match ValidatedBytes::new(bytes, |_| Ok(())) {
                        Ok(validated) => {
                            self.last_good = Some(validated);
                            return LoadedDocument {
                                value,
                                source,
                                diagnostics,
                            };
                        }
                        Err(error) => diagnostics.push(format!("{copy:?}: {error}")),
                    },
                    Err(error) => diagnostics.push(format!("{copy:?}: {error}")),
                },
                Ok(None) => {}
                Err(error) => diagnostics.push(format!("{copy:?}: {error}")),
            }
        }
        LoadedDocument {
            value: defaults,
            source: DocumentSource::Defaults,
            diagnostics,
        }
    }

    /// Commit new validated bytes and retain the last good generation only on success.
    /// The first save also writes a valid backup, so recovery exists immediately.
    pub fn save(
        &mut self,
        bytes: Vec<u8>,
        validate: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<(), StorageError> {
        if bytes.len() > self.limit {
            return Err(StorageError::TooLarge(self.limit));
        }
        let current = ValidatedBytes::new(bytes, validate)?;
        self.storage.commit(
            &self.key,
            &current,
            self.last_good.as_ref().or(Some(&current)),
        )?;
        self.last_good = Some(current);
        Ok(())
    }
}
