//! Bounded debug data observation and nonfatal reload diagnostics.

use crate::{SimError, SimulationData};
use oren_shared::SIMULATION_HZ;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) const FILE_NAMES: [&str; 10] = [
    "environment.ron",
    "simulation.ron",
    "commands.ron",
    "strings.ru.ron",
    "chat.ron",
    "character.ron",
    "arena.ron",
    "skins.ron",
    "surfaces.ron",
    "weather.ron",
];
const MAX_DEFINITION_BYTES: u64 = 1024 * 1024;
const MAX_RELOAD_LOG_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReloadFiles([String; FILE_NAMES.len()]);

impl ReloadFiles {
    pub fn read(directory: &Path) -> Result<Self, SimError> {
        let read = |name: &str| -> Result<String, SimError> {
            let file = match File::open(directory.join(name)) {
                Err(error)
                    if name == "weather.ron" && error.kind() == std::io::ErrorKind::NotFound =>
                {
                    return Ok(include_str!("../../../data/weather.ron").to_owned());
                }
                opened => opened?,
            };
            if file.metadata()?.len() > MAX_DEFINITION_BYTES {
                return Err(SimError::Definition(format!("{name}: файл больше 1 МиБ")));
            }
            let mut text = String::new();
            file.take(MAX_DEFINITION_BYTES + 1)
                .read_to_string(&mut text)?;
            if text.len() as u64 > MAX_DEFINITION_BYTES {
                return Err(SimError::Definition(format!(
                    "{name}: файл вырос больше 1 МиБ"
                )));
            }
            Ok(text)
        };
        Ok(Self([
            read(FILE_NAMES[0])?,
            read(FILE_NAMES[1])?,
            read(FILE_NAMES[2])?,
            read(FILE_NAMES[3])?,
            read(FILE_NAMES[4])?,
            read(FILE_NAMES[5])?,
            read(FILE_NAMES[6])?,
            read(FILE_NAMES[7])?,
            read(FILE_NAMES[8])?,
            read(FILE_NAMES[9])?,
        ]))
    }

    pub fn parse(&self, directory: &Path) -> Result<SimulationData, SimError> {
        let mut data = SimulationData::parse(&self.0[0], &self.0[1], &self.0[2], &self.0[3])?;
        data.conversation = oren_chat::sim::conversation::ConversationRules::from_ron(&self.0[4])?;
        data.character = oren_characters::sim::CharacterDefinition::from_ron(&self.0[5])?;
        data.arena = oren_shared::arena::ArenaDefinition::from_ron(&self.0[6])?;
        let mut local_skins = oren_shared::skins::SkinCatalog::from_ron(&self.0[7])?;
        if local_skins
            .starter_for(oren_shared::Permission::Player)
            .is_none()
        {
            local_skins.skins.extend(
                data.skins
                    .skins
                    .into_iter()
                    .filter(|skin| skin.id.selectable_by(oren_shared::Permission::Player)),
            );
        }
        data.skins = local_skins;
        data.surfaces = crate::vehicle_chassis::SurfaceDefinitions::from_ron(&self.0[8])?;
        data.weather =
            oren_env::weather::WeatherConfig::from_ron(&self.0[9]).map_err(SimError::Definition)?;
        data.validate()?;
        data.source_directory = Some(directory.to_owned());
        data.source_files = Some(self.clone());
        Ok(data)
    }
}

pub(crate) struct ReloadWatcher {
    directory: PathBuf,
    previous: Option<ReloadFiles>,
    last_error: Option<String>,
    next_tick: u64,
}

impl ReloadWatcher {
    pub fn new(directory: PathBuf, previous: Option<ReloadFiles>) -> Self {
        Self {
            directory,
            previous,
            last_error: None,
            next_tick: 0,
        }
    }

    pub fn poll(&mut self, tick: u64) -> Option<Result<SimulationData, String>> {
        if tick < self.next_tick {
            return None;
        }
        self.next_tick = tick.saturating_add(u64::from(SIMULATION_HZ));
        let result = match ReloadFiles::read(&self.directory) {
            Ok(files) => {
                if self.previous.as_ref() == Some(&files) {
                    self.last_error = None;
                    return None;
                }
                let result = files
                    .parse(&self.directory)
                    .map_err(|error| error.to_string());
                self.previous = Some(files);
                result
            }
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = &result {
            if self.last_error.as_ref() == Some(error) {
                return None;
            }
            self.last_error = Some(error.clone());
        } else {
            self.last_error = None;
        }
        Some(result)
    }

    pub fn record(&self, tick: u64, message: &str) {
        let message = format!("Шаг {tick}: {message}");
        if tracing::dispatcher::has_been_set() {
            tracing::warn!("Симуляция/reload: {message}");
            return;
        }
        eprintln!("{message}");
        let outcome = (|| -> std::io::Result<()> {
            let directory = self
                .directory
                .parent()
                .unwrap_or(Path::new("."))
                .join("userdata/logs");
            fs::create_dir_all(&directory)?;
            let path = directory.join("data-reload.log");
            if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > MAX_RELOAD_LOG_BYTES) {
                File::create(&path)?;
            }
            writeln!(
                OpenOptions::new().append(true).create(true).open(path)?,
                "{message}"
            )
        })();
        if let Err(error) = outcome {
            eprintln!("Не удалось записать журнал reload: {error}");
        }
    }
}
