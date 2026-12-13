//! Data definitions, validation, permissions, and typed parsing for server handlers.

pub mod conversation;
mod messages;
pub use messages::CommandMessages;

use bevy_app::{App, Plugin};
use bevy_ecs::resource::Resource;
use oren_shared::{CommandRequest, Permission, ProtocolError, Validate};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the declarative command file.
pub const COMMAND_CATALOG_VERSION: u16 = 1;

/// Argument type and numeric limits, defined by data rather than command-specific parsing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ArgumentKind {
    /// Finite floating-point number, with inclusive lower and configurable upper bound.
    Float {
        /// Inclusive minimum.
        min: f64,
        /// Maximum.
        max: f64,
        /// Whether the maximum itself is rejected.
        max_exclusive: bool,
    },
    /// Whole signed number with inclusive bounds.
    Integer {
        /// Inclusive minimum.
        min: i64,
        /// Inclusive maximum.
        max: i64,
    },
    /// A single token; quoted tokens may contain spaces.
    Word,
    /// The remaining text, preserved literally; must be the last argument.
    Text,
}

/// One positional argument in the generated usage and parser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgumentDefinition {
    /// Russian label displayed in usage help.
    pub name: String,
    /// Value type and validation rules.
    pub kind: ArgumentKind,
    /// Only a trailing sequence of arguments may be optional.
    pub optional: bool,
}

/// Declarative binding to a real, separately registered simulation handler.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDefinition {
    /// Canonical lowercase ASCII slash-command name without the slash.
    pub name: String,
    /// Alternative lowercase names, with no duplicates anywhere in the catalog.
    pub aliases: Vec<String>,
    /// Authority supplied by the server's connection identity.
    pub permission: Permission,
    /// Russian help text, stored with the command data.
    pub description: String,
    /// Stable key of an installed authoritative handler.
    pub handler: String,
    /// Ordered typed arguments.
    pub arguments: Vec<ArgumentDefinition>,
}

impl CommandDefinition {
    /// Generate usage from the same data that drives parsing.
    pub fn usage(&self) -> String {
        let mut usage = format!("/{}", self.name);
        for argument in &self.arguments {
            if argument.optional {
                usage.push_str(&format!(" [{}]", argument.name));
            } else {
                usage.push_str(&format!(" <{}>", argument.name));
            }
        }
        usage
    }
}

/// Versioned file representation, validated by CommandCatalog before use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogDefinition {
    /// Data schema version.
    pub version: u16,
    /// Complete definitions; unimplemented handlers must not be registered.
    pub commands: Vec<CommandDefinition>,
}

/// Typed values passed to simulation handlers after full validation.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgumentValue {
    /// A finite value within the definition's limits.
    Float(f64),
    /// An integer within the definition's limits.
    Integer(i64),
    /// Literal Unicode word or remaining text, never a format string.
    Text(String),
}

/// Permission-checked command ready for dispatch by the authoritative simulation.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCommand {
    name: String,
    handler: String,
    arguments: Vec<ArgumentValue>,
}

impl ParsedCommand {
    /// Canonical name, regardless of the alias typed by the player.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Key verified against installed handlers at catalog construction.
    pub fn handler(&self) -> &str {
        &self.handler
    }
    /// Typed positional values; missing optional arguments are omitted.
    pub fn arguments(&self) -> &[ArgumentValue] {
        &self.arguments
    }
}

/// Validation or parsing failure; no handler runs on any of these errors.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CommandError {
    /// Invalid file/schema/binding at startup or reload.
    #[error("Некорректный каталог команд: {0}")]
    Definition(String),
    /// Packet/text boundary validation failed.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    /// A nonexistent or inaccessible name; suggestions include only accessible commands.
    #[error("Неизвестная команда /{name}. Подсказки: {suggestions:?}")]
    Unknown {
        /// Attempted name.
        name: String,
        /// Similar available names in stable order.
        suggestions: Vec<String>,
    },
    /// The server identity lacks the required permission.
    #[error("Недостаточно прав для /{0}")]
    Permission(String),
    /// Missing/extra arguments or a typed value outside its definition.
    #[error("Использование: {usage}. {detail}")]
    Arguments {
        /// Data-generated usage string.
        usage: String,
        /// Human-readable reason.
        detail: ArgumentIssue,
    },
}

/// Typed parsing reason, presented through the runtime's data table.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ArgumentIssue {
    /// Required value absent.
    #[error("missing argument {0}")]
    Missing(String),
    /// Parsing or range check failed.
    #[error("invalid argument {0}")]
    Invalid(String),
    /// Unconsumed trailing tokens.
    #[error("extra arguments")]
    Extra,
    /// Empty or incorrectly delimited quoted token.
    #[error("malformed quoted token")]
    MalformedQuoted,
    /// Closing quote absent.
    #[error("unclosed quoted token")]
    UnclosedQuoted,
    /// No command name.
    #[error("missing command name")]
    MissingName,
}

/// Immutable validated catalog; neither parsing nor help can mutate world state.
#[derive(Debug, Clone, PartialEq, Resource)]
pub struct CommandCatalog {
    definitions: Vec<CommandDefinition>,
    names: BTreeMap<String, usize>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && label.chars().count() <= 128 && !label.chars().any(char::is_control)
}

impl CommandCatalog {
    /// Parse RON and verify every handler key against the actual installed handlers.
    pub fn from_ron(text: &str, installed_handlers: &[&str]) -> Result<Self, CommandError> {
        let definition =
            ron::from_str(text).map_err(|error| CommandError::Definition(error.to_string()))?;
        Self::new(definition, installed_handlers)
    }

    /// Load packaged data. Actual handlers are supplied by the simulation, not this crate.
    pub fn bundled(installed_handlers: &[&str]) -> Result<Self, CommandError> {
        Self::from_ron(
            include_str!("../../../data/commands.ron"),
            installed_handlers,
        )
    }

    /// Validate definitions atomically, preserving the old catalog if a reload fails.
    pub fn new(
        definition: CatalogDefinition,
        installed_handlers: &[&str],
    ) -> Result<Self, CommandError> {
        if definition.version != COMMAND_CATALOG_VERSION || definition.commands.is_empty() {
            return Err(CommandError::Definition("версия или пустой список".into()));
        }
        let handlers: BTreeSet<_> = installed_handlers.iter().copied().collect();
        if handlers.len() != installed_handlers.len() {
            return Err(CommandError::Definition("повтор обработчика".into()));
        }
        let mut names = BTreeMap::new();
        for (index, command) in definition.commands.iter().enumerate() {
            if !valid_label(&command.description) || !handlers.contains(command.handler.as_str()) {
                return Err(CommandError::Definition(format!(
                    "описание или обработчик {}",
                    command.name
                )));
            }
            for name in std::iter::once(&command.name).chain(&command.aliases) {
                if !valid_name(name) || names.insert(name.clone(), index).is_some() {
                    return Err(CommandError::Definition(format!(
                        "неверное или повторное имя {name}"
                    )));
                }
            }
            let mut optional_seen = false;
            let mut labels = BTreeSet::new();
            for (argument_index, argument) in command.arguments.iter().enumerate() {
                if !valid_label(&argument.name)
                    || !labels.insert(argument.name.as_str())
                    || (optional_seen && !argument.optional)
                {
                    return Err(CommandError::Definition(format!(
                        "аргументы {}",
                        command.name
                    )));
                }
                optional_seen |= argument.optional;
                let valid = match argument.kind {
                    ArgumentKind::Float {
                        min,
                        max,
                        max_exclusive,
                    } => {
                        min.is_finite()
                            && max.is_finite()
                            && if max_exclusive { min < max } else { min <= max }
                    }
                    ArgumentKind::Integer { min, max } => min <= max,
                    ArgumentKind::Word => true,
                    ArgumentKind::Text => argument_index + 1 == command.arguments.len(),
                };
                if !valid {
                    return Err(CommandError::Definition(format!(
                        "тип аргумента {}",
                        argument.name
                    )));
                }
            }
        }
        Ok(Self {
            definitions: definition.commands,
            names,
        })
    }

    /// Find a canonical command or alias visible to this server-assigned authority.
    pub fn definition(&self, name: &str, permission: Permission) -> Option<&CommandDefinition> {
        self.names
            .get(&name.trim_start_matches('/').to_ascii_lowercase())
            .and_then(|index| self.definitions.get(*index))
            .filter(|definition| permission >= definition.permission)
    }

    /// List accessible canonical definitions in file order for help/completion.
    pub fn available(&self, permission: Permission) -> impl Iterator<Item = &CommandDefinition> {
        self.definitions
            .iter()
            .filter(move |definition| permission >= definition.permission)
    }

    /// Prefix completion includes aliases, filtered by authoritative permission.
    pub fn complete(&self, prefix: &str, permission: Permission) -> Vec<&str> {
        let prefix = prefix.trim_start_matches('/').to_ascii_lowercase();
        self.names
            .iter()
            .filter_map(|(name, index)| {
                self.definitions
                    .get(*index)
                    .filter(|definition| {
                        permission >= definition.permission && name.starts_with(&prefix)
                    })
                    .map(|_| name.as_str())
            })
            .collect()
    }

    /// Parse and check the entire request before the simulation dispatches any handler.
    pub fn parse(
        &self,
        request: &CommandRequest,
        permission: Permission,
    ) -> Result<ParsedCommand, CommandError> {
        request.validate()?;
        let body = request
            .text
            .strip_prefix('/')
            .ok_or(ProtocolError::InvalidInput("нет /"))?;
        let (name, mut rest) = word(body).map_err(|detail| CommandError::Arguments {
            usage: "/help".into(),
            detail,
        })?;
        let name = name.to_ascii_lowercase();
        let Some(definition) = self
            .names
            .get(&name)
            .and_then(|index| self.definitions.get(*index))
        else {
            let mut candidates: Vec<_> = self
                .available(permission)
                .map(|command| (edit_distance(&name, &command.name), command.name.clone()))
                .filter(|(distance, _)| *distance <= 2)
                .collect();
            candidates.sort();
            return Err(CommandError::Unknown {
                name,
                suggestions: candidates
                    .into_iter()
                    .take(3)
                    .map(|(_, name)| name)
                    .collect(),
            });
        };
        if permission < definition.permission {
            return Err(CommandError::Permission(definition.name.clone()));
        }
        let failure = |detail: ArgumentIssue| CommandError::Arguments {
            usage: definition.usage(),
            detail,
        };
        let mut arguments = Vec::with_capacity(definition.arguments.len());
        for argument in &definition.arguments {
            rest = rest.trim_start();
            if rest.is_empty() {
                if argument.optional {
                    break;
                }
                return Err(failure(ArgumentIssue::Missing(argument.name.clone())));
            }
            let token;
            if matches!(argument.kind, ArgumentKind::Text) {
                token = rest.trim_end().to_owned();
                rest = "";
            } else {
                (token, rest) = word(rest).map_err(&failure)?;
            }
            let invalid = || failure(ArgumentIssue::Invalid(argument.name.clone()));
            let value = match argument.kind {
                ArgumentKind::Float {
                    min,
                    max,
                    max_exclusive,
                } => {
                    let number: f64 = token.replace(',', ".").parse().map_err(|_| invalid())?;
                    if !number.is_finite()
                        || number < min
                        || if max_exclusive {
                            number >= max
                        } else {
                            number > max
                        }
                    {
                        return Err(invalid());
                    }
                    ArgumentValue::Float(number)
                }
                ArgumentKind::Integer { min, max } => {
                    let number = token.parse().map_err(|_| invalid())?;
                    if !(min..=max).contains(&number) {
                        return Err(invalid());
                    }
                    ArgumentValue::Integer(number)
                }
                ArgumentKind::Word | ArgumentKind::Text => ArgumentValue::Text(token),
            };
            arguments.push(value);
        }
        if !rest.trim().is_empty() {
            return Err(failure(ArgumentIssue::Extra));
        }
        Ok(ParsedCommand {
            name: definition.name.clone(),
            handler: definition.handler.clone(),
            arguments,
        })
    }
}

fn word(input: &str) -> Result<(String, &str), ArgumentIssue> {
    let input = input.trim_start();
    if let Some(quoted) = input.strip_prefix('"') {
        let mut result = String::new();
        let mut escaped = false;
        for (index, character) in quoted.char_indices() {
            if escaped {
                if character != '"' && character != '\\' {
                    result.push('\\');
                }
                result.push(character);
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                let rest = &quoted[index + 1..];
                if result.is_empty()
                    || rest
                        .chars()
                        .next()
                        .is_some_and(|character| !character.is_whitespace())
                {
                    return Err(ArgumentIssue::MalformedQuoted);
                }
                return Ok((result, rest));
            } else {
                result.push(character);
            }
        }
        return Err(ArgumentIssue::UnclosedQuoted);
    }
    let end = input.find(char::is_whitespace).unwrap_or(input.len());
    if end == 0 {
        return Err(ArgumentIssue::MissingName);
    }
    Ok((input[..end].to_owned(), &input[end..]))
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<_> = right.chars().collect();
    let mut two_rows_back = vec![0; right.len() + 1];
    let mut previous: Vec<_> = (0..=right.len()).collect();
    let mut next = vec![0; right.len() + 1];
    let mut previous_character = None;
    for (row, left_character) in left.chars().enumerate() {
        next[0] = row + 1;
        for (column, right_character) in right.iter().enumerate() {
            next[column + 1] = (next[column] + 1)
                .min(previous[column + 1] + 1)
                .min(previous[column] + usize::from(left_character != *right_character));
            if column > 0
                && previous_character == Some(*right_character)
                && left_character == right[column - 1]
            {
                // Swapping adjacent letters is one typing mistake.
                next[column + 1] = next[column + 1].min(two_rows_back[column - 1] + 1);
            }
        }
        std::mem::swap(&mut two_rows_back, &mut previous);
        std::mem::swap(&mut previous, &mut next);
        previous_character = Some(left_character);
    }
    previous.last().copied().unwrap_or(0)
}

/// Core Bevy catalog integration with no window, graphics, or chat UI.
pub struct CommandCatalogPlugin {
    catalog: CommandCatalog,
}

impl CommandCatalogPlugin {
    /// Install a fully validated catalog; handlers stay owned by the simulation.
    pub fn new(catalog: CommandCatalog) -> Self {
        Self { catalog }
    }
}

impl Plugin for CommandCatalogPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(self.catalog.clone());
    }
}
