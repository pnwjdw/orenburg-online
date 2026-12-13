//! Versioned core definitions and Russian response templates.

use crate::{SimError, command_handlers, map_collision::runtime::places::PlaceCatalog};
use oren_chat::sim::CommandCatalog;
use oren_chat::sim::conversation::ConversationRules;
use oren_env::{EnvironmentConfig, weather::WeatherConfig};
use oren_shared::Permission;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Versioned initial character/session definition. Runtime state is kept separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SimulationDefinition {
    /// Definition schema version.
    pub version: u16,
    /// Spawn position in meters, Y up.
    pub spawn_position: [f32; 3],
    /// Initial heading in radians.
    pub spawn_yaw: f32,
    /// Initial health in [0, 100].
    pub initial_health: f32,
    /// Initial armour in [0, 100].
    pub initial_armour: f32,
    /// Server-granted authority, never supplied by a Hello packet.
    pub permission: Permission,
}

impl SimulationDefinition {
    pub(crate) fn validate(&self) -> Result<(), SimError> {
        if self.version != 1
            || !self.spawn_position.iter().all(|value| value.is_finite())
            || !self.spawn_yaw.is_finite()
            || !self.initial_health.is_finite()
            || !self.initial_armour.is_finite()
            || !(0.0..=100.0).contains(&self.initial_health)
            || !(0.0..=100.0).contains(&self.initial_armour)
        {
            return Err(SimError::Definition("параметры начала мира".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CoreStrings {
    #[serde(default)]
    pub recovery: crate::player_recovery::Messages,
    pub skin_changed: String,
    pub skin_unknown: String,
    pub version: u16,
    pub command_errors: oren_chat::sim::CommandMessages,
    pub time_set: String,
    pub speed_set: String,
    pub position: String,
    pub help: String,
    pub unknown_help: String,
    pub quit: String,
    pub disconnected: String,
    pub handshake_required: String,
    pub duplicate_hello: String,
    pub stale_command: String,
    pub no_vehicle: String,
    pub chat_sent: String,
    pub chat_cleared: String,
    pub fps_toggled: String,
    pub video_toggled: String,
    #[serde(default = "default_screenshot_toggled")]
    pub screenshot_toggled: String,
    #[serde(default = "default_fly_toggled")]
    pub fly_toggled: String,
    #[serde(default)]
    pub presentation: crate::commands::gestures::Messages,
}

// Version 3 predates the screenshot window; retain existing customized text.
fn default_screenshot_toggled() -> String {
    "Окно снимка экрана переключено.".into()
}

fn default_fly_toggled() -> String {
    "Режим свободной камеры переключён.".into()
}

/// Validated input definitions. Loading a replacement never mutates the live world.
#[derive(Debug, Clone)]
pub struct SimulationData {
    /// Authoritative rendering-independent appearance choices.
    pub skins: oren_shared::skins::SkinCatalog,
    /// Bounded development-ground collision geometry, shared with the client through snapshots.
    pub arena: oren_shared::arena::ArenaDefinition,
    /// Server tire material definitions and exact arena-name bindings.
    pub surfaces: crate::vehicle_chassis::SurfaceDefinitions,
    /// Validated physical character definition, loaded with other world data.
    pub character: oren_characters::sim::CharacterDefinition,
    /// Initial environment values, editable before constructing the simulation.
    pub environment: EnvironmentConfig,
    /// Seasonal air conditions and deterministic weather transition weights.
    pub weather: WeatherConfig,
    /// Initial character and server permission.
    pub definition: SimulationDefinition,
    pub(crate) catalog: CommandCatalog,
    pub(crate) map_places: PlaceCatalog,
    pub(crate) hospitals: Vec<[f32; 2]>,
    pub(crate) objects: crate::object_catalog::Catalog,
    pub(crate) strings: CoreStrings,
    pub(crate) conversation: ConversationRules,
    // Keep the startup catalog for the lifetime of this server's inventories.
    pub(crate) weapons: crate::weapon_inventory::StartingCatalog,
    pub(crate) materials: crate::weapon_combat::Materials,
    pub(crate) vehicle_damage: crate::vehicle_damage::DamageRules,
    pub(crate) source_directory: Option<PathBuf>,
    pub(crate) source_files: Option<crate::reload::ReloadFiles>,
    pub(crate) stock_chassis: Option<oren_vehicles::StockChassisCatalog>,
    pub(crate) cargo_beds: Option<oren_vehicles::CargoBedCatalog>,
    pub(crate) front_seats: Option<oren_vehicles::CabinCatalog>,
    pub(crate) stock_tuning: Option<oren_vehicles::StockTuning>,
}

impl SimulationData {
    /// Initial command budget installed in an embedded server's new sessions.
    pub fn chat_rate_policy(&self) -> oren_chat::sim::conversation::RatePolicy {
        self.conversation.definition().rate
    }

    /// Validate command presentation data against real handlers and their contracts.
    pub fn command_catalog(text: &str) -> Result<CommandCatalog, SimError> {
        let handlers: Vec<_> = command_handlers()
            .iter()
            .map(|handler| handler.key)
            .collect();
        let catalog = CommandCatalog::from_ron(text, &handlers)?;
        crate::commands::validate_bindings(&catalog)?;
        Ok(catalog)
    }

    /// Load packaged defaults compiled from the same editable data files.
    pub fn bundled() -> Result<Self, SimError> {
        Self::parse(
            include_str!("../../../data/environment.ron"),
            include_str!("../../../data/simulation.ron"),
            include_str!("../../../data/commands.ron"),
            include_str!("../../../data/strings.ru.ron"),
        )
    }

    /// Read external definitions before world creation; errors are explicit.
    pub fn from_directory(directory: &Path) -> Result<Self, SimError> {
        let mut data = crate::reload::ReloadFiles::read(directory)?.parse(directory)?;
        if let Some(text) = optional_definition(directory, "objects.ron")? {
            data.objects = crate::object_catalog::Catalog::load(Some(&text))?;
        }
        if let Some(places) = optional_definition(directory, "map-places.ron")? {
            data.map_places = PlaceCatalog::from_ron(&places)?;
        }
        if let Some(points) = optional_definition(directory, "hospitals.ron")? {
            data.hospitals =
                ron::from_str(&points).map_err(|error| SimError::Definition(error.to_string()))?;
            if data.hospitals.len() > 4096
                || data
                    .hospitals
                    .iter()
                    .any(|&[x, z]| !oren_shared::surfaces::is_world_position([x, 0.0, z]))
            {
                return Err(SimError::Definition("координаты больниц".into()));
            }
        }
        if let Some(weapons) = optional_definition(directory, "weapons.ron")? {
            data.weapons = crate::weapon_inventory::StartingCatalog::from_ron(&weapons)?;
        }
        if let Some(rules) = optional_definition(directory, "vehicle-damage.ron")? {
            data.vehicle_damage = crate::vehicle_damage::DamageRules::from_ron(&rules)?;
        }
        if let Some(materials) = optional_definition(directory, "materials.ron")? {
            data.materials = crate::weapon_combat::Materials::from_ron(&materials)?;
        }
        let cargo_beds = optional_definition(directory, "vehicles/cargo-beds.ron")?;
        let Some(stock) = optional_definition(directory, "vehicles/stock-chassis.ron")? else {
            if cargo_beds.is_some() {
                return Err(SimError::Definition(
                    "файл открытых кузовов требует каталог штатных шасси".into(),
                ));
            }
            return Ok(data);
        };
        let stock = oren_vehicles::StockChassisCatalog::from_ron(&stock)
            .map_err(|error| SimError::Definition(error.to_string()))?;
        if let Some(beds) = cargo_beds {
            let beds = oren_vehicles::CargoBedCatalog::from_ron(&beds, &stock)
                .map_err(|error| SimError::Definition(error.to_string()))?;
            for chassis in stock.vehicles() {
                crate::vehicle_world::cargo_bed::shape_for_stock(chassis, Some(&beds))?;
            }
            data.cargo_beds = Some(beds);
        }
        for file in [
            "vehicles/front-seats.ron",
            "vehicles/supplied-dff-front-seats.ron",
        ] {
            if let Some(anchors) = optional_definition(directory, file)? {
                let anchors = oren_vehicles::CabinCatalog::from_ron(&anchors, &stock)
                    .map_err(|error| SimError::Definition(error.to_string()))?;
                if let Some(existing) = &mut data.front_seats {
                    existing
                        .append(anchors)
                        .map_err(|error| SimError::Definition(error.to_string()))?;
                } else {
                    data.front_seats = Some(anchors);
                }
            }
        }
        if let Some(fittings) = optional_definition(directory, "vehicles/stock-tuning.ron")? {
            data.stock_tuning = Some(
                oren_vehicles::StockTuning::from_ron(&fittings, &stock)
                    .map_err(|error| SimError::Definition(error.to_string()))?,
            );
        }
        data.stock_chassis = Some(stock);
        Ok(data)
    }

    /// Local singleplayer recovery policy; dedicated servers should use strict loading.
    /// Returns a diagnostic when compiled defaults had to replace missing or invalid data.
    pub fn from_directory_or_bundled(directory: &Path) -> Result<(Self, Option<String>), SimError> {
        match Self::from_directory(directory) {
            Ok(data) => Ok((data, None)),
            Err(error) => {
                let mut data = Self::bundled()?;
                data.source_directory = Some(directory.to_owned());
                Ok((
                    data,
                    Some(format!(
                        "Определения симуляции {} отклонены: {error}; используются встроенные данные",
                        directory.display()
                    )),
                ))
            }
        }
    }

    pub(crate) fn parse(
        environment: &str,
        definition: &str,
        commands: &str,
        strings: &str,
    ) -> Result<Self, SimError> {
        let handlers: Vec<_> = command_handlers()
            .iter()
            .map(|handler| handler.key)
            .collect();
        let data = Self {
            skins: oren_shared::skins::SkinCatalog::bundled()?,
            arena: oren_shared::arena::ArenaDefinition::bundled()?,
            surfaces: crate::vehicle_chassis::SurfaceDefinitions::bundled()?,
            character: oren_characters::sim::CharacterDefinition::bundled()?,
            environment: EnvironmentConfig::from_ron(environment)?,
            weather: WeatherConfig::bundled().map_err(SimError::Definition)?,
            definition: ron::from_str(definition)
                .map_err(|error| SimError::Definition(error.to_string()))?,
            catalog: CommandCatalog::from_ron(commands, &handlers)?,
            map_places: PlaceCatalog::bundled()?,
            hospitals: Vec::new(),
            strings: ron::from_str(strings)
                .map_err(|error| SimError::Definition(error.to_string()))?,
            source_directory: None,
            objects: crate::object_catalog::Catalog::load(None)?,
            source_files: None,
            stock_chassis: None,
            cargo_beds: None,
            front_seats: None,
            stock_tuning: None,
            conversation: ConversationRules::bundled()?,
            weapons: crate::weapon_inventory::StartingCatalog::from_ron(include_str!(
                "../../../data/weapons.ron"
            ))?,
            materials: crate::weapon_combat::Materials::bundled()?,
            vehicle_damage: crate::vehicle_damage::DamageRules::bundled()?,
        };
        data.validate()?;
        Ok(data)
    }

    pub(crate) fn validate(&self) -> Result<(), SimError> {
        oren_shared::encode_packet(&oren_shared::ServerMessage::SkinCatalog(self.skins.clone()))?;
        oren_shared::Validate::validate(&self.arena)?;
        self.surfaces.validate_arena(&self.arena)?;
        self.character.validate()?;
        self.definition.validate()?;
        self.environment.validate()?;
        self.weather
            .validate()
            .map_err(|error| SimError::Definition(error.into()))?;
        crate::commands::validate_bindings(&self.catalog)?;
        if self
            .catalog
            .available(Permission::Dev)
            .any(|command| command.usage().chars().count() > 512)
        {
            return Err(SimError::Definition(
                "слишком длинная подсказка команды".into(),
            ));
        }
        let strings = &self.strings;
        strings.recovery.validate()?;
        strings.presentation.validate()?;
        if !matches!(strings.version, 3 | 4)
            || [
                &strings.time_set,
                &strings.skin_changed,
                &strings.skin_unknown,
                &strings.speed_set,
                &strings.position,
                &strings.help,
                &strings.unknown_help,
                &strings.quit,
                &strings.disconnected,
                &strings.handshake_required,
                &strings.duplicate_hello,
                &strings.stale_command,
                &strings.no_vehicle,
                &strings.chat_sent,
                &strings.chat_cleared,
                &strings.fps_toggled,
                &strings.video_toggled,
                &strings.screenshot_toggled,
                &strings.fly_toggled,
            ]
            .iter()
            .any(|text| {
                text.trim().is_empty()
                    || text.chars().count() > 1024
                    || text.chars().any(char::is_control)
            })
        {
            return Err(SimError::Definition("таблица строк".into()));
        }
        strings
            .command_errors
            .validate()
            .map_err(|error| SimError::Definition(error.to_string()))?;
        let names = self
            .catalog
            .available(Permission::Dev)
            .map(|command| command.name.chars().count() + 3)
            .sum::<usize>();
        for (text, fields) in [
            (&strings.time_set, vec![("hour", 340)]),
            (&strings.skin_changed, vec![("id", 3), ("name", 64)]),
            (&strings.skin_unknown, vec![("id", 20)]),
            (&strings.speed_set, vec![("speed", 340)]),
            (&strings.position, vec![("x", 48), ("y", 48), ("z", 48)]),
            (&strings.help, vec![("commands", names)]),
            (&strings.unknown_help, vec![("command", 144)]),
        ] {
            oren_shared::text::validate_template(text, &fields, 4096)
                .map_err(|error| SimError::Definition(error.to_string()))?;
        }
        Ok(())
    }
}

fn optional_definition(directory: &Path, file: &str) -> Result<Option<String>, SimError> {
    use std::io::Read;

    let handle = match std::fs::File::open(directory.join(file)) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut text = String::new();
    handle
        .take(oren_vehicles::MAX_CATALOG_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > oren_vehicles::MAX_CATALOG_BYTES {
        return Err(SimError::Definition(format!("Файл {file} больше 2 МиБ")));
    }
    Ok(Some(text))
}
