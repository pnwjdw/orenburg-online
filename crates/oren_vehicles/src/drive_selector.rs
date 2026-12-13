//! Factory transfer-case capabilities and the driver's available selections.

use crate::{CatalogError, DriveLayout, invalid};
use serde::{Deserialize, Serialize};

/// Driver-selectable transfer-case positions exposed by the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveMode {
    /// Rear-wheel drive in high range.
    Rear,
    /// Four-wheel drive in high range.
    Full,
    /// Four-wheel drive in low range.
    Low,
}

impl DriveMode {
    /// Canonical position written in an authoritative command reply.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rear => "2H",
            Self::Full => "4H",
            Self::Low => "4L",
        }
    }
}

/// Factory selector that can be assigned to a specific stock model.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DriveSelector {
    /// The authored axle layout is fixed.
    #[default]
    Fixed,
    /// A rear-drive pickup can engage its front axle in high range.
    PartTimeAwd {
        /// Front share when four-wheel drive is engaged.
        front_share: f32,
    },
    /// A permanent AWD SUV can select a measured low-range reduction.
    LowRange {
        /// Mechanical transfer-case reduction compared with high range.
        reduction: f32,
    },
}

impl DriveSelector {
    pub(crate) fn is_fixed(&self) -> bool {
        *self == Self::Fixed
    }

    pub(crate) fn validate(self, stock: DriveLayout) -> Result<(), CatalogError> {
        match (self, stock) {
            (Self::Fixed, _) => Ok(()),
            (Self::PartTimeAwd { front_share }, DriveLayout::Rwd) => {
                DriveLayout::Awd { front_share }.validate()
            }
            (Self::LowRange { reduction }, DriveLayout::Awd { .. })
                if (1.15..=5.0).contains(&reduction) =>
            {
                Ok(())
            }
            _ => Err(invalid(
                "режимы раздаточной коробки не соответствуют штатному приводу",
            )),
        }
    }

    /// Default factory setting at vehicle creation.
    pub const fn default_mode(self) -> Option<DriveMode> {
        match self {
            Self::Fixed => None,
            Self::PartTimeAwd { .. } => Some(DriveMode::Rear),
            Self::LowRange { .. } => Some(DriveMode::Full),
        }
    }

    /// Resolve one supported choice to its axle layout and transfer reduction.
    pub const fn setting(self, stock: DriveLayout, mode: DriveMode) -> Option<(DriveLayout, f32)> {
        match (self, mode) {
            (Self::PartTimeAwd { .. }, DriveMode::Rear) => Some((stock, 1.0)),
            (Self::PartTimeAwd { front_share }, DriveMode::Full) => {
                Some((DriveLayout::Awd { front_share }, 1.0))
            }
            (Self::LowRange { .. }, DriveMode::Full) => Some((stock, 1.0)),
            (Self::LowRange { reduction }, DriveMode::Low) => Some((stock, reduction)),
            _ => None,
        }
    }
}
