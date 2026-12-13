//! Stable nonzero identities, allocated only by the authoritative simulation.

use crate::ProtocolError;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

macro_rules! identity {
    ($name:ident, $description:literal) => {
        #[doc = $description]
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Construct an identity; zero is never a valid identifier.
            pub const fn new(value: u64) -> Option<Self> {
                match NonZeroU64::new(value) {
                    Some(value) => Some(Self(value)),
                    None => None,
                }
            }

            /// Return the stable wire and persistence representation.
            pub const fn get(self) -> u64 {
                self.0.get()
            }
        }
    };
}

identity!(
    NetId,
    "Stable network identity of an entity, independent of Bevy Entity."
);
identity!(
    PlayerId,
    "Stable account/player identity, independent of the character."
);
identity!(
    CharacterId,
    "Stable role-play character identity, independent of the player."
);

/// Monotonic, serializable allocator that never recycles or wraps an entity ID.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdAllocator {
    next: Option<NonZeroU64>,
}

impl Default for IdAllocator {
    fn default() -> Self {
        Self {
            next: Some(NonZeroU64::MIN),
        }
    }
}

impl IdAllocator {
    /// Restore the first unused identifier from validated persistence state.
    pub fn from_next(next: u64) -> Result<Self, ProtocolError> {
        let next = NonZeroU64::new(next).ok_or(ProtocolError::InvalidInput("нулевой NetId"))?;
        Ok(Self { next: Some(next) })
    }

    /// Allocate exactly once; exhausting the address space returns an error.
    pub fn allocate(&mut self) -> Result<NetId, ProtocolError> {
        let value = self.next.ok_or(ProtocolError::IdExhausted)?;
        self.next = value.get().checked_add(1).and_then(NonZeroU64::new);
        Ok(NetId(value))
    }
}
