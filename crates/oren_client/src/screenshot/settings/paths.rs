//! Windows drive and existing-ancestor validation, independent of the CWD.

use std::{
    fs,
    path::{Component, Path, PathBuf, Prefix},
};

fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*".contains(c))
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(super) fn validate_choice(choice: &str) -> Result<(), String> {
    if choice.is_empty() {
        return Ok(());
    }
    if choice.chars().count() > 260 || choice.trim() != choice {
        return Err("Недопустимая длина или пробелы по краям папки снимков".into());
    }
    let bytes = choice.as_bytes();
    let tail = if bytes.len() >= 3 && bytes[1] == b':' {
        if !(bytes[0].eq_ignore_ascii_case(&b'Z') || bytes[0].eq_ignore_ascii_case(&b'F'))
            || !matches!(bytes[2], b'/' | b'\\')
        {
            return Err("Папка снимков должна находиться на диске Z:".into());
        }
        &choice[3..]
    } else {
        if choice.starts_with(['/', '\\']) {
            return Err("UNC, device и пути от корня диска недопустимы".into());
        }
        choice
    };
    // A trailing separator is harmless, but empty intermediate components and
    // dot traversal are rejected before Windows normalizes them away.
    let tail = tail.trim_end_matches(['/', '\\']);
    if tail.is_empty() || tail.split(['/', '\\']).all(valid_name) {
        Ok(())
    } else {
        Err("Недопустимое имя папки снимков (.., устройство, поток или символ)".into())
    }
}

fn is_z(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) if letter.eq_ignore_ascii_case(&b'Z') || letter.eq_ignore_ascii_case(&b'F')))
}

/// Resolve each existing directory, including junctions and symbolic links.
/// A nonexistent suffix is appended only after the last existing Z ancestor
/// has been checked. No path is created here, including on failure.
pub(super) fn checked_directory(path: &Path) -> Result<PathBuf, String> {
    if !is_z(path) {
        return Err("Каталог должен быть абсолютным путём на диске Z:".into());
    }
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) => {
                resolved.push(component.as_os_str());
                // A verbatim drive prefix reports absolute but cannot be read
                // until its root separator has been appended.
                continue;
            }
            Component::RootDir => resolved.push(component.as_os_str()),
            Component::Normal(name) => {
                if !name.to_str().is_some_and(valid_name) {
                    return Err("Недопустимый компонент каталога снимков".into());
                }
                resolved.push(name);
            }
            _ => return Err("Относительные компоненты каталога снимков недопустимы".into()),
        }
        match fs::symlink_metadata(&resolved) {
            Ok(_) => {
                let actual = resolved
                    .canonicalize()
                    .map_err(|error| format!("Папка снимков: {error}"))?;
                if !is_z(&actual) {
                    return Err("Ссылка или junction выводит папку снимков за диск Z:".into());
                }
                if !actual.is_dir() {
                    return Err("В пути папки снимков находится файл".into());
                }
                resolved = actual;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Проверка папки снимков: {error}")),
        }
    }
    Ok(resolved)
}

pub(super) fn resolve(game_root: &Path, choice: &str) -> Result<PathBuf, String> {
    validate_choice(choice)?;
    let root = checked_directory(game_root)?;
    if !root.is_dir() {
        return Err("Корень игры не существует".into());
    }
    let selected = if choice.is_empty() {
        root.join("userdata/screenshots")
    } else if Path::new(choice).is_absolute() {
        PathBuf::from(choice)
    } else {
        root.join(choice)
    };
    checked_directory(&selected)
}
