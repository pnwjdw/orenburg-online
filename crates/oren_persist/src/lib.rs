//! Portable runtime roots and bounded, recoverable file storage without engine dependencies.

mod document;
mod logs;
mod paths;
mod storage;

pub use document::{DocumentSource, DocumentStore, LoadedDocument};
pub use logs::{LogWriter, PruneReport, RunLog};
pub use paths::{DEVELOPMENT_LOCATOR, DevelopmentLocator, RootOrigin, RuntimePaths};
pub use storage::{CopyKind, FileStorage, Storage, StorageError, StorageKey, ValidatedBytes};
