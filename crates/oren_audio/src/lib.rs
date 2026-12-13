//! Deterministic, original sound synthesis used by the Windows and Linux client.
//!
//! The generators write samples without allocating. The sound device, spatial
//! buses and gameplay event routing are owned by the client integration.

mod footfall;

pub use footfall::{Action, Footfall, FootfallBank, FootfallError, Surface};

mod mixer;
pub use mixer::{AmbienceFrame, Bus, EngineSource, FeedbackCue, Listener, Mixer, WaterCue};

mod events;
pub use events::{ContactFrame, ContactSequence, ContactSound, ContactSource};

mod engine;
pub use engine::{EngineSound, EngineVoice};

mod weapon;
pub use weapon::{WeaponCue, WeaponSound};

mod engine_catalog;
pub use engine_catalog::{EngineCatalog, EngineCatalogError};
