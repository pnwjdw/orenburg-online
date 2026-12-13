use super::{FacadeStorage, MapStorage, invalid, read_file, valid_digest, verified_directory};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

const DIRECTORY: &str = "data/map-facades";
const MAX_CONFIG_BYTES: u64 = 2 * 1024;

/// Optional client and portable-package binding for one exact base map index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FacadeConfig {
    /// Version of the config schema, independent of the binary tile version.
    pub version: u16,
    /// Exact lowercase SHA-256 of the verified base map index.
    pub map_index_sha256: String,
    /// Exact lowercase SHA-256 of the facade layer's index.
    pub facade_index_sha256: String,
}

impl FacadeConfig {
    /// Current config schema version.
    pub const VERSION: u16 = 1;

    /// The only selected binding path for the exact base map index, relative to the project.
    pub fn relative_path(map: &MapStorage) -> PathBuf {
        Path::new(DIRECTORY).join(file_name(map))
    }

    /// Read bounded original config bytes without following a file or directory link.
    /// The absent exact path gives `None`; callers may decode the bytes with RON.
    pub fn read_bytes(root: &Path, map: &MapStorage) -> io::Result<Option<Vec<u8>>> {
        let data = (|| {
            let dir = verified_directory(&root.join(DIRECTORY), false)?;
            read_file(&dir.path.join(file_name(map)), None, MAX_CONFIG_BYTES)
        })();
        match data {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Verify the config against the supplied base map and open that exact layer in `assets/maps`.
    pub fn open(&self, root: &Path, map: &MapStorage) -> io::Result<FacadeStorage> {
        if self.version != Self::VERSION
            || self.map_index_sha256 != map.index_sha256()
            || !valid_digest(&self.facade_index_sha256)
        {
            return Err(invalid(
                "Привязка фасадов не соответствует закреплённой карте или версии",
            ));
        }
        FacadeStorage::open(root.join("assets/maps"), map, &self.facade_index_sha256)
    }
}

fn file_name(map: &MapStorage) -> String {
    format!("{}.ron", map.index_sha256())
}
