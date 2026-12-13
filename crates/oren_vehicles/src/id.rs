use crate::{CatalogError, invalid};
use serde::{Deserialize, Serialize};
use std::fmt;

fn checked(value: String) -> Result<String, CatalogError> {
    if value.is_empty()
        || value.len() > 64
        || !value.as_bytes()[0].is_ascii_lowercase()
        || !value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(invalid("ID: 1–64 символа a-z, 0-9, _, первый символ a-z"));
    }
    Ok(value)
}

macro_rules! identifier {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// Construct a bounded lowercase identifier, without paths or whitespace.
            pub fn new(value: impl Into<String>) -> Result<Self, CatalogError> {
                checked(value.into()).map(Self)
            }

            /// Borrow its stable text representation.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = CatalogError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

identifier!(
    VehicleId,
    "Stable original vehicle identity, never a display name."
);
identifier!(PartId, "Stable original tuning part identity.");
identifier!(
    MountId,
    "A named attachment point unique within one vehicle."
);
identifier!(
    FitId,
    "Declared mating-interface identity; not a geometric-fit proof."
);

impl VehicleId {
    /// Compatibility target for a retired duplicate. Prefer an exact catalogue row when present.
    pub fn replacement_for_legacy_id(&self) -> Option<Self> {
        (self.as_str() == "romero").then(|| Self("gaz_m1".into()))
    }
}
