//! Bounded development-ground geometry shared by physics and presentation.

use crate::{ProtocolError, Validate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// One static physical box, with the same pose and dimensions in both runtimes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArenaBox {
    /// Stable data identifier; this is not an ECS or network entity identifier.
    pub name: String,
    /// Full box dimensions in metres.
    pub size: [f32; 3],
    /// World centre, with Y up.
    pub position: [f32; 3],
    /// Euler rotation around X, Y and Z in degrees.
    pub rotation_degrees: [f32; 3],
    /// Linear-independent sRGB surface colour in [0, 1].
    pub color: [f32; 3],
}

/// Small editable test ground, replicated as data until the city chunk pipeline is installed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArenaDefinition {
    /// Geometry schema version.
    pub version: u16,
    /// Physical and visual static bodies, at most 32.
    pub boxes: Vec<ArenaBox>,
}

impl ArenaDefinition {
    /// Parse and validate the complete definition before installing any geometry.
    pub fn from_ron(text: &str) -> Result<Self, ProtocolError> {
        let definition: Self =
            ron::from_str(text).map_err(|error| ProtocolError::Codec(error.to_string()))?;
        definition.validate()?;
        Ok(definition)
    }
    /// Use the same editable ground compiled into both game processes.
    pub fn bundled() -> Result<Self, ProtocolError> {
        Self::from_ron(include_str!("../../../data/arena.ron"))
    }
}

impl Validate for ArenaDefinition {
    fn validate(&self) -> Result<(), ProtocolError> {
        if self.version != 1 || self.boxes.is_empty() || self.boxes.len() > 32 {
            return Err(ProtocolError::InvalidInput("версия или размер площадки"));
        }
        let mut names = BTreeSet::new();
        for body in &self.boxes {
            if body.name.is_empty()
                || body.name.len() > 48
                || !body
                    .name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                || !names.insert(&body.name)
                || !body
                    .size
                    .iter()
                    .all(|value| value.is_finite() && (0.005..=512.0).contains(value))
                || !body
                    .position
                    .iter()
                    .all(|value| value.is_finite() && value.abs() <= 1024.0)
                || !body
                    .rotation_degrees
                    .iter()
                    .all(|value| value.is_finite() && value.abs() <= 360.0)
                || !body
                    .color
                    .iter()
                    .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
            {
                return Err(ProtocolError::InvalidInput("геометрия площадки"));
            }
        }
        Ok(())
    }
}
