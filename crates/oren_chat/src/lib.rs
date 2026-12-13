//! Authoritative chat and declarative command catalog, without client dependencies.

pub mod sim;

#[cfg(feature = "client")]
pub mod view;
