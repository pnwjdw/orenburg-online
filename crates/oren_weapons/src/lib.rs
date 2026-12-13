//! Authoritative inventory and fixed-tick action state for fictional game equipment.

pub mod aim_control;
pub mod ballistics;
mod catalog;
mod inventory;
mod materials;

pub use catalog::{Catalog, CatalogError, Definition, WEAPON_TICK_HZ, WeaponClass};
pub use inventory::{Control, Equipment, Event, GrantError, Input, Inventory, Rounds, StepError};
pub use materials::{MaterialCatalog, MaterialError};
