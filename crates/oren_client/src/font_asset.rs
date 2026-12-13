//! Pinned Cyrillic font loaded before any bytes reach the native font parser.

use sha2::{Digest, Sha256};
use std::{error::Error, fs::File, io::Read, path::Path};

pub(crate) const BUNDLED: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf");
const SHA256: &str = "478c558ea716033cd60c03438f628dfa75694dcf6b5f6d505a2f05fd2b4f3823";

pub(crate) struct LoadedFont {
    pub bytes: Vec<u8>,
    pub fallback: bool,
    pub warning: Option<String>,
}

pub(crate) fn load(path: &Path) -> Result<LoadedFont, Box<dyn Error>> {
    let disk = (|| -> Result<Vec<u8>, Box<dyn Error>> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if !valid(&bytes) {
            return Err("Шрифт не прошёл проверку размера/SHA-256".into());
        }
        Ok(bytes)
    })();
    match disk {
        Ok(bytes) => Ok(LoadedFont {
            bytes,
            fallback: false,
            warning: None,
        }),
        Err(error) => {
            if !valid(BUNDLED) {
                return Err(
                    "Повреждён встроенный резервный шрифт; требуется исправная сборка".into(),
                );
            }
            Ok(LoadedFont {
                bytes: BUNDLED.to_vec(),
                fallback: true,
                warning: Some(format!(
                    "Шрифт {} недоступен: {error}; используется встроенный OFL-шрифт с кириллицей",
                    path.display()
                )),
            })
        }
    }
}

fn valid(bytes: &[u8]) -> bool {
    bytes.len() == BUNDLED.len() && format!("{:x}", Sha256::digest(bytes)) == SHA256
}
