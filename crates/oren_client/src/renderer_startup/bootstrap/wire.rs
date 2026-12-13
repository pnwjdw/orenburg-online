//! Bounded, process-scoped records for the startup supervisor.

use super::supervisor::{Attempt, Backend, Event, Failure, Notice};
use oren_persist::{CopyKind, FileStorage, Storage, StorageError, StorageKey, ValidatedBytes};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{error::Error, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub const MAX_NOTICES: u64 = 128;
const MAX_RECORD: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendName {
    Dx12,
    Vulkan,
}

impl From<Backend> for BackendName {
    fn from(value: Backend) -> Self {
        match value {
            Backend::Dx12 => Self::Dx12,
            Backend::Vulkan => Self::Vulkan,
        }
    }
}

impl From<BackendName> for Backend {
    fn from(value: BackendName) -> Self {
        match value {
            BackendName::Dx12 => Self::Dx12,
            BackendName::Vulkan => Self::Vulkan,
        }
    }
}

impl BackendName {
    pub fn requested(self) -> &'static str {
        match self {
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    AdapterAvailable,
    LoadingSceneData,
    ActiveWindow,
    SuspendedWindow,
    VerifiedFrame,
    AdapterUnavailable,
    RenderError,
    SceneDataError,
    UserClosed,
}

impl From<Signal> for Event {
    fn from(value: Signal) -> Self {
        match value {
            Signal::AdapterAvailable => Self::AdapterAvailable,
            Signal::LoadingSceneData => Self::LoadingSceneData,
            Signal::ActiveWindow => Self::ActiveWindow,
            Signal::SuspendedWindow => Self::SuspendedWindow,
            Signal::VerifiedFrame => Self::Frame {
                visible_pbr_surfaces: 2,
                ready_frames: 3,
                usable_scene_pixels: true,
            },
            Signal::AdapterUnavailable => Self::Failed(Failure::AdapterUnavailable),
            Signal::RenderError => Self::Failed(Failure::RenderError),
            Signal::SceneDataError => Self::Failed(Failure::SceneDataError),
            Signal::UserClosed => Self::UserClosed,
        }
    }
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    version: u8,
    token: String,
    pid: u32,
    backend: BackendName,
}

impl From<Attempt> for Identity {
    fn from(value: Attempt) -> Self {
        Self {
            version: 1,
            token: format!("{:032x}", value.token),
            pid: value.pid,
            backend: value.backend.into(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventRecord {
    identity: Identity,
    sequence: u64,
    signal: Signal,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Permit {
    identity: Identity,
    frame_sequence: u64,
}

pub struct Channel {
    store: FileStorage,
    prefix: String,
}

impl Channel {
    pub fn open(root: &Path, token: u128) -> Result<Self> {
        let canonical = root.canonicalize()?;
        let userdata = canonical.join("userdata");
        #[cfg(windows)]
        verify_userdata_drive(&canonical, &userdata)?;

        let store = FileStorage::open(&userdata)?;
        if !store.root().starts_with(&canonical) {
            return Err("Startup reports must remain in runtime userdata".into());
        }
        Ok(Self {
            store,
            prefix: format!("reports/startup-supervisor/{token:032x}"),
        })
    }

    pub fn mark(&mut self, attempt: Attempt, sequence: u64, signal: Signal) -> Result<()> {
        self.write(
            &event_filename(sequence)?,
            &EventRecord {
                identity: attempt.into(),
                sequence,
                signal,
            },
        )
    }

    pub fn next(&self, attempt: Attempt, sequence: u64) -> Result<Option<Notice>> {
        let Some(record) = self.read::<EventRecord>(&event_filename(sequence)?)? else {
            return Ok(None);
        };
        if record.identity != Identity::from(attempt) || record.sequence != sequence {
            return Err("Startup event has a different owner or sequence".into());
        }
        Ok(Some(Notice {
            attempt,
            sequence,
            event: record.signal.into(),
        }))
    }

    pub fn permit(&mut self, attempt: Attempt, frame_sequence: u64) -> Result<()> {
        self.write(
            "permit.json",
            &Permit {
                identity: attempt.into(),
                frame_sequence,
            },
        )
    }

    pub fn permitted(&self, attempt: Attempt, frame_sequence: u64) -> Result<bool> {
        Ok(self.read::<Permit>("permit.json")?
            == Some(Permit {
                identity: attempt.into(),
                frame_sequence,
            }))
    }

    pub fn finish(&mut self, outcome: &'static str, detail: &str) -> Result<()> {
        self.write(
            "result.json",
            &ResultRecord {
                version: 1,
                outcome,
                detail,
            },
        )
    }

    fn key(&self, name: &str) -> Result<StorageKey> {
        Ok(StorageKey::new(&format!("{}/{name}", self.prefix))?)
    }

    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let key = self.key(name)?;
        match self.store.read(&key, CopyKind::Primary, MAX_RECORD) {
            Ok(value) => value
                .map(|bytes| serde_json::from_slice(&bytes))
                .transpose()
                .map_err(Into::into),
            Err(StorageError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn write<T: Serialize>(&mut self, name: &str, record: &T) -> Result<()> {
        let key = self.key(name)?;
        let bytes = ValidatedBytes::new(serde_json::to_vec(record)?, |bytes| {
            (bytes.len() <= MAX_RECORD)
                .then_some(())
                .ok_or_else(|| String::from("Startup record too large"))
        })?;
        self.store.commit(&key, &bytes, None)?;
        Ok(())
    }
}

#[derive(Serialize)]
struct ResultRecord<'a> {
    version: u8,
    outcome: &'static str,
    detail: &'a str,
}

fn event_filename(sequence: u64) -> Result<String> {
    if !(1..=MAX_NOTICES).contains(&sequence) {
        return Err("Startup event budget exhausted".into());
    }
    Ok(format!("event-{sequence:03}.json"))
}

#[cfg(windows)]
fn verify_userdata_drive(runtime: &Path, userdata: &Path) -> Result<()> {
    use std::path::{Component, Prefix};
    match runtime.components().next() {
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                Prefix::Disk(b'Z' | b'z' | b'F' | b'f')
                    | Prefix::VerbatimDisk(b'Z' | b'z' | b'F' | b'f')
            ) =>
        {
            if userdata.exists()
                && !userdata.canonicalize()?.starts_with(
                    runtime
                        .canonicalize()
                        .unwrap_or_else(|_| runtime.to_path_buf()),
                )
            {
                return Err("Startup userdata points outside the Z runtime".into());
            }
            Ok(())
        }
        _ => Err("Startup reports require a Z runtime".into()),
    }
}
