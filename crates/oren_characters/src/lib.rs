//! Character definitions and authoritative systems; graphics are added under client features.

pub mod sim;

/// Versioned authored motion bindings and playback calibration.
pub mod animation;

pub mod supplied_skins;

/// Client-owned presentation of received authoritative character snapshots.
#[cfg(feature = "client")]
pub mod view;
