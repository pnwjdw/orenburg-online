//! Data-driven presentation of typed parser failures.

use super::{ArgumentIssue, CommandError};
use oren_shared::text::{render, validate_template};
use serde::Deserialize;

/// Localizable command rejection templates, validated before catalog installation.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandMessages {
    /// Unknown command and accessible suggestions.
    pub unknown: String,
    /// A command requiring a higher server permission.
    pub permission: String,
    /// Usage plus a typed argument explanation.
    pub arguments: String,
    /// Missing required argument.
    pub missing: String,
    /// Invalid or out-of-range argument.
    pub invalid: String,
    /// Extra arguments.
    pub extra: String,
    /// Empty or malformed quoted token.
    pub malformed_quoted: String,
    /// Unterminated quoted token.
    pub unclosed_quoted: String,
    /// Missing command name.
    pub missing_name: String,
    /// Invalid protocol or internal catalog request, with details confined to the log.
    pub unavailable: String,
}

impl CommandMessages {
    /// Check every field and the worst possible protocol display length.
    pub fn validate(&self) -> Result<(), oren_shared::text::TemplateError> {
        for (text, fields, limit) in [
            (
                &self.unknown,
                vec![("name", 144), ("suggestions", 128)],
                4096,
            ),
            (&self.permission, vec![("name", 144)], 4096),
            (
                &self.arguments,
                vec![("usage", 512), ("detail", 1024)],
                4096,
            ),
            (&self.missing, vec![("argument", 256)], 1024),
            (&self.invalid, vec![("argument", 256)], 1024),
            (&self.extra, vec![], 1024),
            (&self.malformed_quoted, vec![], 1024),
            (&self.unclosed_quoted, vec![], 1024),
            (&self.missing_name, vec![], 1024),
            (&self.unavailable, vec![], 4096),
        ] {
            validate_template(text, &fields, limit)?;
        }
        Ok(())
    }

    /// Render from typed data once; user-provided braces and percent signs remain literal.
    pub fn format(&self, error: &CommandError) -> String {
        match error {
            CommandError::Unknown { name, suggestions } => render(
                &self.unknown,
                &[("name", name), ("suggestions", &suggestions.join(", "))],
            ),
            CommandError::Permission(name) => render(&self.permission, &[("name", name)]),
            CommandError::Arguments { usage, detail } => {
                let detail = match detail {
                    ArgumentIssue::Missing(name) => render(&self.missing, &[("argument", name)]),
                    ArgumentIssue::Invalid(name) => render(&self.invalid, &[("argument", name)]),
                    ArgumentIssue::Extra => self.extra.clone(),
                    ArgumentIssue::MalformedQuoted => self.malformed_quoted.clone(),
                    ArgumentIssue::UnclosedQuoted => self.unclosed_quoted.clone(),
                    ArgumentIssue::MissingName => self.missing_name.clone(),
                };
                render(&self.arguments, &[("usage", usage), ("detail", &detail)])
            }
            CommandError::Definition(_) | CommandError::Protocol(_) => self.unavailable.clone(),
        }
    }
}
